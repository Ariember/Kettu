use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};

use kettu_protocol_bridge::control::{
    BridgeOutMessage, ControlWriter, Lease, LeaseStore, run_control_script,
};
use kettu_protocol_bridge::proxy::{ANTHROPIC_VERSION_HEADER_VALUE, TransportPool};
use kettu_protocol_bridge::server::{BridgeServer, extract_model_and_stream};
use kettu_protocol_bridge::{
    is_addr_in_use, is_addr_in_use_message, is_bind_permission_denied,
    is_bind_permission_denied_message, is_loopback_listen_host,
};

#[derive(Clone, Default)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    fn events(&self) -> Vec<BridgeOutMessage> {
        let raw = self.0.lock().unwrap();
        let text = String::from_utf8_lossy(&raw);
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str::<BridgeOutMessage>(l).expect("valid control event JSON"))
            .collect()
    }
}

impl io::Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct TestServer {
    url: String,
    shutdown: Option<oneshot::Sender<()>>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

async fn spawn_http_mock<F, Fut>(handler: F) -> TestServer
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        let builder = AutoBuilder::new(TokioExecutor::new());
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let h = Arc::clone(&handler);
                    let b = builder.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = b.serve_connection(io, service_fn(move |req| {
                            let h = Arc::clone(&h);
                            async move { Ok::<_, Infallible>(h(req).await) }
                        })).await;
                    });
                }
            }
        }
    });

    TestServer {
        url: format!("http://{addr}"),
        shutdown: Some(tx),
    }
}

async fn spawn_bridge(store: Arc<LeaseStore>, writer: Option<Arc<ControlWriter>>) -> TestServer {
    let transports = Arc::new(TransportPool::new());
    let server = Arc::new(BridgeServer::new(store, transports, writer));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();

    tokio::spawn(async move {
        let builder = AutoBuilder::new(TokioExecutor::new());
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let srv = Arc::clone(&server);
                    let b = builder.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = b.serve_connection(io, service_fn(move |req| {
                            let srv = Arc::clone(&srv);
                            async move { Ok::<_, Infallible>(srv.handle(req).await) }
                        })).await;
                    });
                }
            }
        }
    });

    TestServer {
        url: format!("http://{addr}"),
        shutdown: Some(tx),
    }
}

fn direct_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

#[test]
fn test_loopback_listen_host_validation() {
    for allowed in ["127.0.0.1", "127.0.1.9", "localhost", "::1", "[::1]"] {
        assert!(
            is_loopback_listen_host(allowed),
            "expected loopback host {allowed:?} to be allowed"
        );
    }
    for denied in ["0.0.0.0", "::", "192.168.1.10", "example.com", ""] {
        assert!(
            !is_loopback_listen_host(denied),
            "expected non-loopback host {denied:?} to be rejected"
        );
    }
}

#[test]
fn test_port_bind_conflict_detection() {
    assert!(is_addr_in_use(&io::Error::from(io::ErrorKind::AddrInUse)));
    assert!(is_addr_in_use_message(
        "listen tcp 127.0.0.1:42001: bind: Only one usage of each socket address is normally permitted."
    ));
    assert!(is_bind_permission_denied(&io::Error::from(
        io::ErrorKind::PermissionDenied
    )));
    assert!(is_bind_permission_denied_message(
        "listen tcp 127.0.0.1:42001: bind: An attempt was made to access a socket in a way forbidden by its access permissions."
    ));
    assert!(!is_bind_permission_denied_message(
        "transient startup crash"
    ));
}

#[tokio::test]
async fn test_token_lifecycle_and_isolation() {
    let upstream = spawn_http_mock(|_req| async {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from_static(
                br#"{"id":"chatcmpl-1","object":"chat.completion","model":"deepseek-chat","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}}"#,
            )))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(Arc::clone(&writer))).await;

    let control_input = format!(
        r#"{{"type":"lease_set","token":"tok-a","upstreamUrl":"{}","agentProtocol":"claude","upstreamProtocol":"openai","authKind":"bearer","apiKey":"upstream-key-a"}}
{{"type":"lease_set","token":"tok-b","upstreamUrl":"{}","agentProtocol":"claude","upstreamProtocol":"openai","authKind":"bearer","apiKey":"upstream-key-b"}}
"#,
        upstream.url, upstream.url
    );
    assert!(!run_control_script(&control_input, &store, Some(&writer)));

    let client = direct_client();
    let call = |token: &str| {
        let client = client.clone();
        let url = format!("{}/v1/messages", srv.url);
        let token = token.to_owned();
        async move {
            let mut req = client
                .post(&url)
                .header("content-type", "application/json")
                .body(r#"{"model":"deepseek-chat","max_tokens":32,"messages":[{"role":"user","content":"hi"}]}"#);
            if !token.is_empty() {
                req = req.header("authorization", format!("Bearer {token}"));
            }
            req.send().await.unwrap().status().as_u16()
        }
    };

    assert_eq!(call("").await, 401);
    assert_eq!(call("unknown").await, 401);
    assert_eq!(call("tok-a").await, 200);
    assert_eq!(call("tok-b").await, 200);

    // Revoking tok-a must not affect tok-b.
    run_control_script(
        r#"{"type":"lease_delete","token":"tok-a"}"#,
        &store,
        Some(&writer),
    );
    assert_eq!(call("tok-a").await, 401);
    assert_eq!(call("tok-b").await, 200);
}

#[tokio::test]
async fn test_auth_forwarding_honors_all_modes_including_loopback() {
    let last_headers: Arc<Mutex<(String, String, String)>> =
        Arc::new(Mutex::new((String::new(), String::new(), String::new())));
    let capture = Arc::clone(&last_headers);

    let upstream = spawn_http_mock(move |req| {
        let capture = Arc::clone(&capture);
        async move {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let xkey = req
                .headers()
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let custom = req
                .headers()
                .get("x-custom-tenant")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            *capture.lock().unwrap() = (auth, xkey, custom);

            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"id":"chatcmpl-1","object":"chat.completion","model":"test","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#,
                )))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    let cases = [
        ("bearer", "local-42", "acme", "Bearer local-42", "", "acme"),
        ("x-api-key", "xkey-short", "beta", "", "xkey-short", "beta"),
        ("none", "ignored-when-none", "gamma", "", "", "gamma"),
    ];

    for (auth_kind, api_key, tenant, want_auth, want_xkey, want_custom) in cases {
        let session_token = format!("session-secret-{auth_kind}");
        let mut headers = HashMap::new();
        headers.insert("X-Custom-Tenant".to_owned(), tenant.to_owned());
        store.set(Lease {
            token: session_token.clone(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: "claude".to_owned(),
            upstream_protocol: "openai".to_owned(),
            auth_kind: auth_kind.to_owned(),
            api_key: api_key.to_owned(),
            headers,
            proxy_url: String::new(),
        });

        let resp = client
            .post(format!("{}/v1/messages", srv.url))
            .header("x-api-key", &session_token)
            .header("content-type", "application/json")
            .body(
                r#"{"model":"test","max_tokens":16,"messages":[{"role":"user","content":"ping"}]}"#,
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);

        let (got_auth, got_xkey, got_custom) = last_headers.lock().unwrap().clone();
        assert_eq!(got_auth, want_auth);
        assert_eq!(got_xkey, want_xkey);
        assert_eq!(got_custom, want_custom);
        assert!(!got_auth.contains(&session_token));
        assert!(!got_xkey.contains(&session_token));
    }
}

#[tokio::test]
async fn test_count_tokens_forward_and_local_fallback() {
    let anthropic_with_count = spawn_http_mock(|req| async move {
        if req.uri().path() == "/v1/messages/count_tokens" {
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(br#"{"input_tokens":321}"#)))
                .unwrap();
        }
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap()
    })
    .await;

    let upstream_404 = spawn_http_mock(|_req| async {
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    store.set(Lease {
        token: "tok-forward".to_owned(),
        upstream_url: anthropic_with_count.url.clone(),
        agent_protocol: "openai-response".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "ant-key".to_owned(),
        ..Lease::default()
    });
    store.set(Lease {
        token: "tok-chat-fallback".to_owned(),
        upstream_url: format!("{}/v1", upstream_404.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "oai-key".to_owned(),
        ..Lease::default()
    });

    let resp1 = client
        .post(format!("{}/v1/responses/input_tokens", srv.url))
        .header("authorization", "Bearer tok-forward")
        .body(r#"{"model":"claude-sonnet-4","input":"hello world"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp1.status().as_u16(), 200);
    let parsed1: Value = serde_json::from_str(&resp1.text().await.unwrap()).unwrap();
    assert_eq!(parsed1["input_tokens"], 321);

    let resp2 = client
        .post(format!("{}/v1/messages/count_tokens", srv.url))
        .header("authorization", "Bearer tok-chat-fallback")
        .body(r#"{"model":"deepseek-chat","messages":[{"role":"user","content":"Estimate these tokens please!"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status().as_u16(), 200);
    let parsed2: Value = serde_json::from_str(&resp2.text().await.unwrap()).unwrap();
    assert!(parsed2["input_tokens"].as_i64().unwrap() >= 5);
}

#[tokio::test]
async fn test_proxy_used_for_remote_and_bypassed_for_loopback() {
    let proxy_hits = Arc::new(Mutex::new(0usize));
    let hits_clone = Arc::clone(&proxy_hits);

    let proxy_server = spawn_http_mock(move |_req| {
        let hits = Arc::clone(&hits_clone);
        async move {
            *hits.lock().unwrap() += 1;
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"id":"chatcmpl-proxy","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"via-proxy"},"finish_reason":"stop"}]}"#,
                )))
                .unwrap()
        }
    })
    .await;

    let direct_loopback = spawn_http_mock(|_req| async {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from_static(
                br#"{"id":"chatcmpl-direct","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"direct-loopback"},"finish_reason":"stop"}]}"#,
            )))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    store.set_default_proxy(&proxy_server.url);
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    store.set(Lease {
        token: "tok-remote".to_owned(),
        upstream_url: "http://remote-provider.invalid/v1".to_owned(),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "remote-key".to_owned(),
        ..Lease::default()
    });
    store.set(Lease {
        token: "tok-local".to_owned(),
        upstream_url: format!("{}/v1", direct_loopback.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "local-key".to_owned(),
        ..Lease::default()
    });

    let r_remote = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-remote")
        .body(r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r_remote.status().as_u16(), 200);
    assert!(r_remote.text().await.unwrap().contains("via-proxy"));

    let r_local = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-local")
        .body(r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r_local.status().as_u16(), 200);
    assert!(r_local.text().await.unwrap().contains("direct-loopback"));

    assert_eq!(*proxy_hits.lock().unwrap(), 1);
}

#[tokio::test]
async fn test_conversion_error_reporting_and_secret_redaction() {
    let upstream = spawn_http_mock(|req| async move {
        let fail = req
            .headers()
            .get("x-fail")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let (status, body) = match fail {
            "401" => (
                StatusCode::UNAUTHORIZED,
                r#"{"error":{"message":"Invalid key sk-super-secret-value"}}"#,
            ),
            "404" => (
                StatusCode::NOT_FOUND,
                r#"{"error":{"message":"This model models/gemini-2.5-flash is no longer available to new users for sk-super-secret-value"}}"#,
            ),
            "422" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"error":{"message":"Unsupported tool schema for sk-super-secret-value"}}"#,
            ),
            "502" => (
                StatusCode::BAD_GATEWAY,
                r#"{"error":{"message":"Upstream unavailable for sk-super-secret-value"}}"#,
            ),
            _ => (
                StatusCode::BAD_REQUEST,
                r#"{"error":{"message":"Unsupported tool schema for sk-super-secret-value"}}"#,
            ),
        };
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body)))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    let cases = [
        ("tok-400", "", 400u16),
        ("tok-422", "422", 422),
        ("tok-401", "401", 401),
        ("tok-404", "404", 404),
        ("tok-502", "502", 502),
    ];

    for (token, fail_header, want_status) in cases {
        let mut headers = HashMap::new();
        if !fail_header.is_empty() {
            headers.insert("X-Fail".to_owned(), fail_header.to_owned());
        }
        store.set(Lease {
            token: token.to_owned(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: "openai-response".to_owned(),
            upstream_protocol: "openai".to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: "sk-super-secret-value".to_owned(),
            headers,
            proxy_url: String::new(),
        });

        let resp = client
            .post(format!("{}/v1/responses", srv.url))
            .header("authorization", format!("Bearer {token}"))
            .body(r#"{"model":"deepseek-chat","input":"hi"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), want_status);
        let body = resp.text().await.unwrap();
        assert!(
            !body.contains("sk-super-secret-value"),
            "API key leaked into HTTP response: {body}"
        );
    }

    let emitted = events.events();
    assert_eq!(emitted.len(), 2, "got events: {emitted:?}");
    assert_eq!(emitted[0].msg_type, "conversion_error");
    assert_eq!(emitted[0].token.as_deref(), Some("tok-400"));
    assert_eq!(emitted[0].status, Some(400));
    assert_eq!(emitted[0].stage.as_deref(), Some("upstream"));
    assert_eq!(emitted[1].msg_type, "conversion_error");
    assert_eq!(emitted[1].token.as_deref(), Some("tok-422"));
    assert_eq!(emitted[1].status, Some(422));
    assert_eq!(emitted[1].stage.as_deref(), Some("upstream"));
    for ev in &emitted {
        assert!(
            !ev.detail
                .as_deref()
                .unwrap_or("")
                .contains("sk-super-secret-value")
        );
    }
}

#[tokio::test]
async fn test_golden_codex_apply_patch_responses_to_chat() {
    let captured = Arc::new(Mutex::new((String::new(), Vec::new())));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
            *cap.lock().unwrap() = (path, body);

            let sse = [
                r#"data: {"id":"chatcmpl-patch","object":"chat.completion.chunk","created":1700000000,"model":"deepseek-chat","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_patch_2","type":"function","function":{"name":"apply_patch","arguments":"{\"input\":\"*** Begin Patch\\n*** Update File: main.go\\n@@\\n-old\\n+new\\n*** End Patch\"}"}}]},"finish_reason":null}]}"#,
                r#"data: {"id":"chatcmpl-patch","object":"chat.completion.chunk","created":1700000000,"model":"deepseek-chat","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":42,"completion_tokens":18,"total_tokens":60}}"#,
                "data: [DONE]",
            ]
            .join("\n\n")
                + "\n\n";

            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    store.set(Lease {
        token: "codex-lease".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "openai-response".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "deepseek-key".to_owned(),
        ..Lease::default()
    });

    let codex_req = r#"{
		"model": "deepseek-chat",
		"stream": true,
		"instructions": "You are a coding assistant.",
		"tools": [
			{
				"type": "custom",
				"name": "apply_patch",
				"description": "Use the apply_patch tool to edit files.",
				"format": {
					"type": "grammar",
					"syntax": "lark",
					"definition": "start: /.+/"
				}
			}
		],
		"input": [
			{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Update main.go"}]},
			{"type": "custom_tool_call", "call_id": "call_patch_1", "name": "apply_patch", "input": "*** Begin Patch\n*** End Patch"},
			{"type": "custom_tool_call_output", "call_id": "call_patch_1", "output": "Success"}
		]
	}"#;

    let resp = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer codex-lease")
        .header("content-type", "application/json")
        .body(codex_req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse_text = resp.text().await.unwrap();

    let (received_path, received_body) = captured.lock().unwrap().clone();
    assert_eq!(received_path, "/v1/chat/completions");
    let upstream_payload: Value = serde_json::from_slice(&received_body).unwrap();
    assert!(upstream_payload.get("messages").is_some());
    assert!(String::from_utf8_lossy(&received_body).contains(r#""apply_patch""#));

    assert!(sse_text.contains("response.completed"), "{sse_text}");
    assert!(sse_text.contains("apply_patch"), "{sse_text}");
    assert!(sse_text.contains("custom_tool_call"), "{sse_text}");
    assert!(sse_text.contains("*** Update File: main.go"), "{sse_text}");
}

#[tokio::test]
async fn test_golden_claude_tool_use_to_chat() {
    let captured = Arc::new(Mutex::new((String::new(), Vec::new())));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
            *cap.lock().unwrap() = (path, body);

            let sse = [
                r#"data: {"id":"chatcmpl-claude","object":"chat.completion.chunk","created":1700000000,"model":"gpt-4o","choices":[{"index":0,"delta":{"role":"assistant","content":"Checking file..."},"finish_reason":null}]}"#,
                r#"data: {"id":"chatcmpl-claude","object":"chat.completion.chunk","created":1700000000,"model":"gpt-4o","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_read_2","type":"function","function":{"name":"Read","arguments":"{\"path\":\"README.md\"}"}}]},"finish_reason":null}]}"#,
                r#"data: {"id":"chatcmpl-claude","object":"chat.completion.chunk","created":1700000000,"model":"gpt-4o","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":30,"completion_tokens":12,"total_tokens":42}}"#,
                "data: [DONE]",
            ]
            .join("\n\n")
                + "\n\n";

            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    store.set(Lease {
        token: "claude-lease".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "openai-key".to_owned(),
        ..Lease::default()
    });

    let claude_req = r#"{
		"model": "gpt-4o",
		"max_tokens": 1024,
		"stream": true,
		"system": [{"type": "text", "text": "You are Claude Code."}],
		"tools": [
			{
				"name": "Read",
				"description": "Read a file",
				"input_schema": {
					"type": "object",
					"properties": {"path": {"type": "string"}},
					"required": ["path"]
				}
			}
		],
		"messages": [
			{"role": "user", "content": [{"type": "text", "text": "Read README.md"}]},
			{"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"path": "package.json"}}]},
			{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "{\"name\":\"kettu\"}"}]}
		]
	}"#;

    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer claude-lease")
        .header("content-type", "application/json")
        .body(claude_req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse_text = resp.text().await.unwrap();

    let (received_path, received_body) = captured.lock().unwrap().clone();
    assert_eq!(received_path, "/v1/chat/completions");
    let body_str = String::from_utf8_lossy(&received_body);
    assert!(body_str.contains(r#""tool_calls""#));
    assert!(body_str.contains(r#""role":"tool""#));

    for want in [
        "event: message_start",
        r#""type":"tool_use""#,
        r#""name":"Read""#,
        "event: message_stop",
    ] {
        assert!(sse_text.contains(want), "missing {want} in:\n{sse_text}");
    }
}

#[tokio::test]
async fn test_golden_claude_to_openai_responses() {
    let captured = Arc::new(Mutex::new((String::new(), false)));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes();
            let (_, stream) = extract_model_and_stream(&body);
            *cap.lock().unwrap() = (path, stream);

            if !stream {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from_static(
                        br#"{"id":"resp_1","object":"response","status":"completed","model":"gpt-5","output":[{"type":"message","id":"msg_1","status":"completed","role":"assistant","content":[{"type":"output_text","text":"hello from responses"}]}],"usage":{"input_tokens":10,"output_tokens":4,"total_tokens":14}}"#,
                    )))
                    .unwrap();
            }

            let sse = [
                "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_2\",\"model\":\"gpt-5\",\"status\":\"in_progress\"}}",
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"streamed ok\"}",
                "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_2\",\"model\":\"gpt-5\",\"status\":\"completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":3,\"total_tokens\":13}}}",
            ]
            .join("\n\n")
                + "\n\n";
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    store.set(Lease {
        token: "claude-resp-lease".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai-response".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "oai-key".to_owned(),
        ..Lease::default()
    });

    // Non-streaming.
    let resp_ns = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer claude-resp-lease")
        .body(r#"{"model":"gpt-5","max_tokens":64,"stream":false,"messages":[{"role":"user","content":"say hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp_ns.status().as_u16(), 200);
    let body_ns = resp_ns.text().await.unwrap();
    let (path, stream) = captured.lock().unwrap().clone();
    assert_eq!(path, "/v1/responses");
    assert!(!stream);
    assert!(body_ns.contains("hello from responses"), "{body_ns}");

    // Streaming.
    let resp_s = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer claude-resp-lease")
        .body(r#"{"model":"gpt-5","max_tokens":64,"stream":true,"messages":[{"role":"user","content":"say hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp_s.status().as_u16(), 200);
    let body_s = resp_s.text().await.unwrap();
    let (_, stream) = captured.lock().unwrap().clone();
    assert!(stream);
    assert!(body_s.contains("streamed ok"), "{body_s}");
    assert!(body_s.contains("message_stop"), "{body_s}");
}

#[tokio::test]
async fn test_golden_codex_responses_to_anthropic() {
    let captured = Arc::new(Mutex::new((String::new(), String::new())));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let ver = req
                .headers()
                .get("anthropic-version")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            *cap.lock().unwrap() = (path, ver);

            let sse = [
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_ant_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4\",\"content\":[],\"usage\":{\"input_tokens\":15,\"output_tokens\":1}}}",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi from claude\"}}",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}",
            ]
            .join("\n\n")
                + "\n\n";
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    store.set(Lease {
        token: "codex-ant-lease".to_owned(),
        upstream_url: upstream.url.clone(),
        agent_protocol: "openai-response".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "ant-secret".to_owned(),
        ..Lease::default()
    });

    let resp = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer codex-ant-lease")
        .body(r#"{"model":"claude-sonnet-4","stream":true,"input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();

    let (path, ver) = captured.lock().unwrap().clone();
    assert_eq!(path, "/v1/messages");
    assert_eq!(ver, ANTHROPIC_VERSION_HEADER_VALUE);
    assert!(body.contains("hi from claude"), "{body}");
    assert!(body.contains("response.completed"), "{body}");
}

#[tokio::test]
async fn test_concurrent_leases_and_requests() {
    let upstream = spawn_http_mock(|req| async move {
        let tenant = req
            .headers()
            .get("x-tenant")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("none")
            .to_owned();
        let body = format!(
            r#"{{"id":"c-{tenant}","object":"chat.completion","model":"m","choices":[{{"index":0,"message":{{"role":"assistant","content":"reply-{tenant}"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}}}"#
        );
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body)))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    let mut handles = Vec::new();
    for i in 0..16 {
        let token = format!("tok-conc-{i}");
        let mut headers = HashMap::new();
        headers.insert("X-Tenant".to_owned(), format!("t{i}"));
        store.set(Lease {
            token: token.clone(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: "claude".to_owned(),
            upstream_protocol: "openai".to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: format!("key-{i}"),
            headers,
            proxy_url: String::new(),
        });

        let c = client.clone();
        let url = format!("{}/v1/messages", srv.url);
        handles.push(tokio::spawn(async move {
            let resp = c
                .post(&url)
                .header("authorization", format!("Bearer {token}"))
                .body(
                    r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#,
                )
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            let text = resp.text().await.unwrap();
            assert!(text.contains(&format!("reply-t{i}")), "got: {text}");
        }));
    }

    for h in handles {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn test_health_models_and_error_paths() {
    let upstream = spawn_http_mock(|req| async move {
        if req.uri().path() == "/v1/models" {
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"object":"list","data":[{"id":"demo-model"}]}"#,
                )))
                .unwrap();
        }
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    // /health requires no token.
    let health = client
        .get(format!("{}/health", srv.url))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status().as_u16(), 200);
    assert_eq!(health.text().await.unwrap(), r#"{"ok":true}"#);

    store.set(Lease {
        token: "tok-misc".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "key".to_owned(),
        ..Lease::default()
    });

    // GET /v1/models forwards to upstream.
    let models = client
        .get(format!("{}/v1/models", srv.url))
        .header("authorization", "Bearer tok-misc")
        .send()
        .await
        .unwrap();
    assert_eq!(models.status().as_u16(), 200);
    assert!(models.text().await.unwrap().contains("demo-model"));

    // GET on POST-only endpoint returns 405.
    let method_err = client
        .get(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-misc")
        .send()
        .await
        .unwrap();
    assert_eq!(method_err.status().as_u16(), 405);

    // Unsupported path returns 404.
    let not_found = client
        .post(format!("{}/v1/unknown", srv.url))
        .header("authorization", "Bearer tok-misc")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(not_found.status().as_u16(), 404);

    // Protocol mismatch returns 400 and records conversion_error.
    let mismatch = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer tok-misc")
        .body(r#"{"model":"m","input":"hi"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(mismatch.status().as_u16(), 400);

    // Invalid JSON returns 400 and records conversion_error.
    let bad_json = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-misc")
        .body("{not-json")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_json.status().as_u16(), 400);

    let emitted = events.events();
    assert_eq!(emitted.len(), 2);
    assert_eq!(emitted[0].stage.as_deref(), Some("request"));
    assert_eq!(emitted[1].stage.as_deref(), Some("request"));
}

#[tokio::test]
async fn test_stream_cancellation_closes_upstream_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    let upstream_disconnected = Arc::new(Notify::new());
    let disc_notify = Arc::clone(&upstream_disconnected);

    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut req_buf = [0u8; 4096];
        let _ = stream.read(&mut req_buf).await;
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
        let _ = stream.write_all(header.as_bytes()).await;

        let first = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello\"},\"finish_reason\":null}]}\n\n";
        let chunk = format!("{:x}\r\n{first}\r\n", first.len());
        let _ = stream.write_all(chunk.as_bytes()).await;
        let _ = stream.flush().await;

        // Keep sending periodic SSE comment heartbeats until peer drops.
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let hb = ":\n\n";
            let c = format!("{:x}\r\n{hb}\r\n", hb.len());
            if stream.write_all(c.as_bytes()).await.is_err() {
                disc_notify.notify_one();
                return;
            }
            let _ = stream.flush().await;
        }
    });

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    store.set(Lease {
        token: "tok-cancel".to_owned(),
        upstream_url: format!("http://{upstream_addr}/v1"),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "key".to_owned(),
        ..Lease::default()
    });

    let client = direct_client();
    let mut resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-cancel")
        .body(r#"{"model":"m","max_tokens":32,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    // Read first chunk then drop response to cancel stream.
    let first_chunk = resp.chunk().await.unwrap().expect("first chunk");
    assert!(!first_chunk.is_empty());
    drop(resp);

    tokio::time::timeout(Duration::from_secs(3), upstream_disconnected.notified())
        .await
        .expect("upstream stream should close promptly after client cancellation");
}

#[tokio::test]
async fn test_binary_cli_control_protocol_and_port_in_use() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;

    let bin = env!("CARGO_BIN_EXE_kettu-protocol-bridge");

    // 1. --version
    let out = Command::new(bin).arg("--version").output().await.unwrap();
    assert!(out.status.success());
    let ver = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(!ver.is_empty());

    // 2. Non-loopback rejected with exit code 2.
    let out = Command::new(bin)
        .args(["--host", "0.0.0.0", "--port", "0"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    // 3. Port already in use emits port_in_use and exits with code 3.
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied_port = occupied.local_addr().unwrap().port();
    let out = Command::new(bin)
        .args(["--host", "127.0.0.1", "--port", &occupied_port.to_string()])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let conflict_line = String::from_utf8_lossy(&out.stdout);
    let msg: BridgeOutMessage = serde_json::from_str(conflict_line.trim()).unwrap();
    assert_eq!(msg.msg_type, "port_in_use");
    assert_eq!(msg.port, Some(occupied_port));
    drop(occupied);

    // 4. Full live control lifecycle: ready -> invalid JSON error -> lease_set -> HTTP -> lease_delete -> shutdown.
    let upstream = spawn_http_mock(|_req| async {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from_static(
                br#"{"id":"c1","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"live-ok"},"finish_reason":"stop"}]}"#,
            )))
            .unwrap()
    })
    .await;

    let mut child = Command::new(bin)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();

    let ready_line = tokio::time::timeout(Duration::from_secs(5), stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("ready line");
    let ready: BridgeOutMessage = serde_json::from_str(&ready_line).unwrap();
    assert_eq!(ready.msg_type, "ready");
    let host = ready.host.unwrap();
    let port = ready.port.unwrap();
    let origin = format!("http://{host}:{port}");

    // Send invalid JSON line -> expect error event, server stays alive.
    stdin.write_all(b"{bad-json\n").await.unwrap();
    stdin.flush().await.unwrap();
    let err_line = tokio::time::timeout(Duration::from_secs(3), stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("error line");
    let err_msg: BridgeOutMessage = serde_json::from_str(&err_line).unwrap();
    assert_eq!(err_msg.msg_type, "error");

    // Set lease.
    let set_cmd = format!(
        r#"{{"type":"lease_set","token":"live-tok","upstreamUrl":"{}/v1","agentProtocol":"claude","upstreamProtocol":"openai","authKind":"bearer","apiKey":"k"}}"#,
        upstream.url
    );
    stdin
        .write_all(format!("{set_cmd}\n").as_bytes())
        .await
        .unwrap();
    stdin.flush().await.unwrap();

    // Wait briefly until lease is applied and verify request succeeds.
    let client = direct_client();
    let mut ok = false;
    for _ in 0..20 {
        let resp = client
            .post(format!("{origin}/v1/messages"))
            .header("authorization", "Bearer live-tok")
            .body(r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#)
            .send()
            .await
            .unwrap();
        if resp.status().as_u16() == 200 {
            let text = resp.text().await.unwrap();
            assert!(text.contains("live-ok"), "{text}");
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ok, "live bridge never accepted lease_set");

    // Delete lease -> 401.
    stdin
        .write_all(b"{\"type\":\"lease_delete\",\"token\":\"live-tok\"}\n")
        .await
        .unwrap();
    stdin.flush().await.unwrap();
    let mut revoked = false;
    for _ in 0..20 {
        let resp = client
            .post(format!("{origin}/v1/messages"))
            .header("authorization", "Bearer live-tok")
            .body(r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#)
            .send()
            .await
            .unwrap();
        if resp.status().as_u16() == 401 {
            revoked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(revoked, "lease_delete did not revoke token");

    // Shutdown cleanly.
    stdin.write_all(b"{\"type\":\"shutdown\"}\n").await.unwrap();
    stdin.flush().await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(0));

    // 5. Stdin EOF (parent exit) also shuts down gracefully with exit code 0.
    let mut child2 = Command::new(bin)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdin2 = child2.stdin.take().unwrap();
    let mut stdout2 = BufReader::new(child2.stdout.take().unwrap()).lines();
    let ready2 = tokio::time::timeout(Duration::from_secs(5), stdout2.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("ready line 2");
    let msg2: BridgeOutMessage = serde_json::from_str(&ready2).unwrap();
    assert_eq!(msg2.msg_type, "ready");
    drop(stdin2);
    let status2 = tokio::time::timeout(Duration::from_secs(5), child2.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status2.code(), Some(0));
}

#[tokio::test]
async fn test_stream_errors_chunked_tool_args_and_passthrough() {
    let upstream = spawn_http_mock(|req| async move {
        let mode = req
            .headers()
            .get("x-mode")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        match mode.as_str() {
            "incomplete-json" => Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from_static(b"data: {\"broken\n\n")))
                .unwrap(),
            "sse-error" => Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from_static(
                    b"event: error\ndata: {\"error\":{\"message\":\"upstream boom sk-hidden\"}}\n\n",
                )))
                .unwrap(),
            "json-fallback" => Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"id":"c1","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"json-despite-stream"},"finish_reason":"stop"}]}"#,
                )))
                .unwrap(),
            "chunked-tool" => {
                let sse = [
                    r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"thinking step"},"finish_reason":null}]}"#,
                    r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_split","type":"function","function":{"name":"apply_patch","arguments":"{\"inp"}}]},"finish_reason":null}]}"#,
                    r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ut\":\"*** Begin Patch\\n+ok\\n*** End Patch\"}"}}]},"finish_reason":null}]}"#,
                    r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
                    "data: [DONE]",
                ]
                .join("\n\n")
                    + "\n\n";
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Full::new(Bytes::from(sse)))
                    .unwrap()
            }
            "count-401" => Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"error":{"message":"bad key sk-hidden"}}"#,
                )))
                .unwrap(),
            _ => Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from_static(
                    b"data: {\"passthrough\":true}\n\ndata: [DONE]\n\n",
                )))
                .unwrap(),
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    let set_lease = |token: &str, agent: &str, up: &str, mode: &str| {
        let mut headers = HashMap::new();
        headers.insert("X-Mode".to_owned(), mode.to_owned());
        store.set(Lease {
            token: token.to_owned(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: agent.to_owned(),
            upstream_protocol: up.to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: "sk-hidden".to_owned(),
            headers,
            proxy_url: String::new(),
        });
    };

    // 1. Incomplete SSE JSON frame -> conversion_error(stream) + SSE error event.
    set_lease("tok-inc", "claude", "openai", "incomplete-json");
    let r = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-inc")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    let body = r.text().await.unwrap();
    assert!(
        body.contains("event: error") && body.contains("incomplete SSE JSON"),
        "{body}"
    );

    // 2. Upstream SSE error event with secret -> redacted conversion_error + Gemini bare JSON error.
    set_lease("tok-err", "gemini", "openai", "sse-error");
    let r = client
        .post(format!(
            "{}/v1beta/models/m:streamGenerateContent?alt=sse",
            srv.url
        ))
        .header("x-goog-api-key", "tok-err")
        .body(r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#)
        .send()
        .await
        .unwrap();
    let body = r.text().await.unwrap();
    assert!(!body.contains("sk-hidden"), "secret leaked: {body}");
    assert!(
        body.contains("[REDACTED]") && !body.starts_with("data:"),
        "{body}"
    );

    // 3. Upstream returns plain JSON even when stream=true -> converted as non-stream JSON.
    set_lease("tok-jf", "claude", "openai", "json-fallback");
    let r = client
        .post(format!("{}/v1/messages", srv.url))
        .header("authorization", "Bearer tok-jf")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert!(r.text().await.unwrap().contains("json-despite-stream"));

    // 4. Chunked custom tool arguments + reasoning_content -> Responses SSE unwraps custom_tool_call cleanly.
    set_lease("tok-chunk", "openai-response", "openai", "chunked-tool");
    let r = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer tok-chunk")
        .body(r#"{"model":"m","stream":true,"tools":[{"type":"custom","name":"apply_patch"}],"input":"patch"}"#)
        .send()
        .await
        .unwrap();
    let body = r.text().await.unwrap();
    assert!(body.contains("thinking step"), "{body}");
    assert!(body.contains("custom_tool_call"), "{body}");
    assert!(
        body.contains("*** Begin Patch\\n+ok\\n*** End Patch"),
        "{body}"
    );

    // 5. Same-protocol stream pass-through preserves bytes verbatim.
    set_lease("tok-pass", "openai", "openai", "pass");
    let r = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer tok-pass")
        .body(r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert!(r.text().await.unwrap().contains(r#"{"passthrough":true}"#));

    // 6. count_tokens propagates 401 with redacted secret instead of falling back to estimate.
    set_lease("tok-c401", "claude", "claude", "count-401");
    let r = client
        .post(format!("{}/v1/messages/count_tokens", srv.url))
        .header("authorization", "Bearer tok-c401")
        .body(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let body = r.text().await.unwrap();
    assert!(
        !body.contains("sk-hidden") && body.contains("[REDACTED]"),
        "{body}"
    );

    let emitted = events.events();
    assert_eq!(emitted.len(), 2, "got events: {emitted:?}");
    assert_eq!(emitted[0].stage.as_deref(), Some("stream"));
    assert_eq!(emitted[1].stage.as_deref(), Some("upstream"));
    assert!(
        !emitted[1]
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("sk-hidden")
    );
}
