use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use kettu_protocol_bridge::control::{Lease, LeaseStore};
use kettu_protocol_bridge::proxy::{
    TransportPool, upstream_count_tokens_url, upstream_inference_url, upstream_models_url,
};
use kettu_protocol_bridge::server::{BridgeServer, is_models_list_path, parse_gemini_model_action};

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

async fn spawn_bridge(store: Arc<LeaseStore>) -> TestServer {
    let transports = Arc::new(TransportPool::new());
    let server = Arc::new(BridgeServer::new(store, transports, None));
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
fn test_parse_gemini_model_action() {
    let cases = [
        (
            "/v1beta/models/gemini-3-pro-preview:streamGenerateContent",
            Some(("gemini-3-pro-preview", "streamGenerateContent")),
        ),
        (
            "/v1/models/gemini-2.5-flash:generateContent",
            Some(("gemini-2.5-flash", "generateContent")),
        ),
        (
            "/models/deepseek-chat:countTokens",
            Some(("deepseek-chat", "countTokens")),
        ),
        (
            "/v1beta/models/deepseek/deepseek-chat:generateContent",
            Some(("deepseek/deepseek-chat", "generateContent")),
        ),
        ("/v1beta/models", None),
        ("/v1beta/models/gemini-3-pro-preview", None),
        ("/v1beta/models/:generateContent", None),
        ("/v1/messages", None),
        ("/other/v1beta/models/x:generateContent", None),
    ];
    for (path, want) in cases {
        assert_eq!(parse_gemini_model_action(path), want, "path={path}");
    }
    for p in ["/models", "/v1/models", "/v1beta/models"] {
        assert!(is_models_list_path(p), "expected {p} to be models list");
    }
    for p in ["/foo/models", "/v1/foo/models", "/v1beta/models/x"] {
        assert!(
            !is_models_list_path(p),
            "expected {p} not to be models list"
        );
    }
}

#[test]
fn test_gemini_upstream_urls() {
    let inference = [
        (
            "https://generativelanguage.googleapis.com/v1beta",
            "gemini-3-pro-preview",
            true,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3-pro-preview:streamGenerateContent?alt=sse",
        ),
        (
            "https://generativelanguage.googleapis.com/v1beta/",
            "models/gemini-2.5-flash",
            false,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent",
        ),
        (
            "http://127.0.0.1:8317",
            "gemini-2.5-pro",
            false,
            "http://127.0.0.1:8317/v1beta/models/gemini-2.5-pro:generateContent",
        ),
        (
            "https://gw.example.com/google/v1",
            "gemini-2.5-pro",
            true,
            "https://gw.example.com/google/v1/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
        ),
        (
            "https://gw.example.com/v1beta",
            "bad?model#x",
            false,
            "https://gw.example.com/v1beta/models/bad%3Fmodel%23x:generateContent",
        ),
    ];
    for (base, model, stream, want) in inference {
        let got = upstream_inference_url(base, "gemini", model, stream).unwrap();
        assert_eq!(got, want);
    }

    assert!(
        upstream_inference_url(
            "https://generativelanguage.googleapis.com/v1beta",
            "gemini",
            "",
            true
        )
        .is_err()
    );
    assert_eq!(
        upstream_count_tokens_url(
            "https://generativelanguage.googleapis.com/v1beta",
            "gemini",
            "gemini-3-pro-preview",
        )
        .as_deref(),
        Some(
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3-pro-preview:countTokens"
        )
    );
    assert_eq!(
        upstream_models_url("https://generativelanguage.googleapis.com/v1beta", "gemini"),
        "https://generativelanguage.googleapis.com/v1beta/models"
    );
    assert_eq!(
        upstream_models_url("http://127.0.0.1:8317", "gemini"),
        "http://127.0.0.1:8317/v1beta/models"
    );

    // Other protocols keep their paths.
    assert_eq!(
        upstream_inference_url(
            "https://api.deepseek.com/v1",
            "openai",
            "deepseek-chat",
            true
        )
        .unwrap(),
        "https://api.deepseek.com/v1/chat/completions"
    );
    assert_eq!(
        upstream_inference_url(
            "https://api.anthropic.com",
            "claude",
            "claude-sonnet-4",
            true
        )
        .unwrap(),
        "https://api.anthropic.com/v1/messages"
    );

    // Fixed query parameters stay on the query string when service paths are appended.
    assert_eq!(
        upstream_inference_url(
            "https://example.org/proxy/v1?api-version=2025-01-01",
            "openai",
            "demo",
            true,
        )
        .unwrap(),
        "https://example.org/proxy/v1/chat/completions?api-version=2025-01-01"
    );
    assert_eq!(
        upstream_inference_url(
            "https://example.org/proxy/v1/?api-version=2025-01-01",
            "openai-response",
            "demo",
            true,
        )
        .unwrap(),
        "https://example.org/proxy/v1/responses?api-version=2025-01-01"
    );
    assert_eq!(
        upstream_inference_url(
            "https://example.org/proxy?api-version=2025-01-01",
            "claude",
            "claude-sonnet-4",
            true,
        )
        .unwrap(),
        "https://example.org/proxy/v1/messages?api-version=2025-01-01"
    );
    assert_eq!(
        upstream_inference_url(
            "https://example.org/v1beta?api-version=2025-01-01",
            "gemini",
            "gemini-2.5-pro",
            true,
        )
        .unwrap(),
        "https://example.org/v1beta/models/gemini-2.5-pro:streamGenerateContent?api-version=2025-01-01&alt=sse"
    );
    assert_eq!(
        upstream_count_tokens_url(
            "https://example.org/proxy?api-version=2025-01-01",
            "claude",
            "claude-sonnet-4",
        )
        .as_deref(),
        Some("https://example.org/proxy/v1/messages/count_tokens?api-version=2025-01-01")
    );
    assert_eq!(
        upstream_models_url(
            "https://example.org/proxy/v1?api-version=2025-01-01",
            "openai",
        ),
        "https://example.org/proxy/v1/models?api-version=2025-01-01"
    );
}

#[tokio::test]
async fn test_gemini_session_token_from_header_and_query() {
    let upstream = spawn_http_mock(|_req| async {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from_static(
                br#"{"id":"chatcmpl-1","object":"chat.completion","model":"deepseek-chat","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}"#,
            )))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store)).await;
    store.set(Lease {
        token: "gemini-session".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "upstream-key".to_owned(),
        ..Lease::default()
    });

    let client = direct_client();
    let body = r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#;

    let resp1 = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:generateContent",
            srv.url
        ))
        .header("x-goog-api-key", "gemini-session")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp1.status().as_u16(), 200);
    assert!(resp1.text().await.unwrap().contains(r#""candidates""#));

    let resp2 = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:generateContent?key=gemini-session",
            srv.url
        ))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status().as_u16(), 200);

    let resp3 = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:generateContent",
            srv.url
        ))
        .header("x-goog-api-key", "wrong")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp3.status().as_u16(), 401);
    let err_json: Value = serde_json::from_str(&resp3.text().await.unwrap()).unwrap();
    assert_eq!(err_json["error"]["code"], 401);
    assert_eq!(err_json["error"]["status"], "UNAUTHENTICATED");
}

#[tokio::test]
async fn test_golden_claude_tool_use_to_gemini() {
    let captured = Arc::new(Mutex::new((
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        Vec::new(),
    )));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let query = req.uri().query().unwrap_or("").to_owned();
            let key = req
                .headers()
                .get("x-goog-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
            *cap.lock().unwrap() = (path, query, key, auth, body);

            let sse = [
                r#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"Checking the file."}]},"index":0}],"modelVersion":"gemini-3-pro-preview"}"#,
                r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"Read","args":{"path":"README.md"}},"thoughtSignature":"c2lnLTE="}]},"finishReason":"STOP","index":0}],"usageMetadata":{"promptTokenCount":30,"candidatesTokenCount":12,"totalTokenCount":42},"modelVersion":"gemini-3-pro-preview"}"#,
            ]
            .join("\r\n\r\n")
                + "\r\n\r\n";

            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store)).await;
    store.set(Lease {
        token: "claude-gemini".to_owned(),
        upstream_url: format!("{}/v1beta", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "gemini".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "google-key".to_owned(),
        ..Lease::default()
    });

    let claude_req = r#"{
		"model": "gemini-3-pro-preview",
		"max_tokens": 1024,
		"stream": true,
		"system": [{"type": "text", "text": "You are a coding agent."}],
		"tools": [{"name": "Read", "description": "Read a file", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}],
		"messages": [
			{"role": "user", "content": [{"type": "text", "text": "Read README.md"}]},
			{"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"path": "package.json"}}]},
			{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "{\"name\":\"demo\"}"}]}
		]
	}"#;

    let resp = direct_client()
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "claude-gemini")
        .body(claude_req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse = resp.text().await.unwrap();

    let (path, query, key, auth, got_body) = captured.lock().unwrap().clone();
    assert_eq!(
        path,
        "/v1beta/models/gemini-3-pro-preview:streamGenerateContent"
    );
    assert_eq!(query, "alt=sse");
    assert_eq!(key, "google-key");
    assert_eq!(auth, "");

    let body_str = String::from_utf8_lossy(&got_body);
    for want in [
        r#""functionCall""#,
        r#""functionResponse""#,
        r#""functionDeclarations""#,
        r#""systemInstruction""#,
    ] {
        assert!(body_str.contains(want), "missing {want} in {body_str}");
    }

    for want in [
        "event: message_start",
        "Checking the file.",
        r#""type":"tool_use""#,
        r#""name":"Read""#,
        "README.md",
        r#""stop_reason":"tool_use""#,
        "event: message_stop",
    ] {
        assert!(sse.contains(want), "missing {want} in:\n{sse}");
    }
}

#[tokio::test]
async fn test_golden_codex_responses_to_gemini() {
    let captured = Arc::new(Mutex::new((String::new(), Vec::new())));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
            *cap.lock().unwrap() = (path, body);

            let sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"functionCall\":{\"name\":\"shell\",\"args\":{\"command\":[\"ls\",\"-la\"]}},\"thoughtSignature\":\"c2lnLTI=\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":20,\"candidatesTokenCount\":5,\"totalTokenCount\":25},\"modelVersion\":\"gemini-3-pro-preview\"}\n\n";
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store)).await;
    store.set(Lease {
        token: "codex-gemini".to_owned(),
        upstream_url: format!("{}/v1beta", upstream.url),
        agent_protocol: "openai-response".to_owned(),
        upstream_protocol: "gemini".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "google-key".to_owned(),
        ..Lease::default()
    });

    let codex_req = r#"{"model":"gemini-3-pro-preview","stream":true,"instructions":"You are Codex.","tools":[{"type":"function","name":"shell","description":"Run a command","parameters":{"type":"object","properties":{"command":{"type":"array","items":{"type":"string"}}},"required":["command"]}}],"input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"list files"}]}]}"#;
    let resp = direct_client()
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer codex-gemini")
        .body(codex_req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse = resp.text().await.unwrap();

    let (path, got_body) = captured.lock().unwrap().clone();
    assert_eq!(
        path,
        "/v1beta/models/gemini-3-pro-preview:streamGenerateContent"
    );
    assert!(String::from_utf8_lossy(&got_body).contains(r#""functionDeclarations""#));
    for want in [
        "response.created",
        r#""type":"function_call""#,
        r#""name":"shell""#,
        "response.completed",
    ] {
        assert!(sse.contains(want), "missing {want} in:\n{sse}");
    }
}

#[tokio::test]
async fn test_golden_gemini_tool_call_to_chat() {
    let captured = Arc::new(Mutex::new((String::new(), String::new(), Vec::new())));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
            *cap.lock().unwrap() = (path, auth, body);

            let sse = [
                r#"data: {"id":"c1","object":"chat.completion.chunk","created":1700000000,"model":"deepseek-chat","choices":[{"index":0,"delta":{"role":"assistant","content":"Let me look."},"finish_reason":null}]}"#,
                r#"data: {"id":"c1","object":"chat.completion.chunk","created":1700000000,"model":"deepseek-chat","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"list_directory","arguments":"{\"path\":\".\"}"}}]},"finish_reason":null}]}"#,
                r#"data: {"id":"c1","object":"chat.completion.chunk","created":1700000000,"model":"deepseek-chat","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":40,"completion_tokens":9,"total_tokens":49}}"#,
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
    let srv = spawn_bridge(Arc::clone(&store)).await;
    store.set(Lease {
        token: "gemini-chat".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "deepseek-key".to_owned(),
        ..Lease::default()
    });

    let gemini_req = r#"{
		"systemInstruction": {"parts": [{"text": "You are Gemini CLI."}]},
		"tools": [{"functionDeclarations": [{"name": "list_directory", "description": "List a folder", "parameters": {"type": "OBJECT", "properties": {"path": {"type": "STRING"}}, "required": ["path"]}}]}],
		"contents": [{"role": "user", "parts": [{"text": "What is in this folder?"}]}]
	}"#;

    let resp = direct_client()
        .post(format!(
            "{}/v1beta/models/deepseek-chat:streamGenerateContent?alt=sse",
            srv.url
        ))
        .header("x-goog-api-key", "gemini-chat")
        .body(gemini_req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse = resp.text().await.unwrap();

    let (path, auth, got_body) = captured.lock().unwrap().clone();
    assert_eq!(path, "/v1/chat/completions");
    assert_eq!(auth, "Bearer deepseek-key");
    let up_req: Value = serde_json::from_slice(&got_body).unwrap();
    assert_eq!(up_req["model"], "deepseek-chat");
    assert_eq!(up_req["stream"], true);
    assert_eq!(up_req["tools"].as_array().unwrap().len(), 1);
    // Schema types normalized from OBJECT/STRING -> object/string.
    assert_eq!(
        up_req["tools"][0]["function"]["parameters"]["type"],
        "object"
    );
    assert_eq!(
        up_req["tools"][0]["function"]["parameters"]["properties"]["path"]["type"],
        "string"
    );

    let mut saw_text = false;
    let mut saw_call = false;
    for block in sse.trim().split("\n\n") {
        let line = block.trim();
        assert!(
            line.starts_with("data: "),
            "Gemini SSE frame without data prefix: {line:?}\nfull:\n{sse}"
        );
        let payload = line.strip_prefix("data: ").unwrap();
        let _: Value = serde_json::from_str(payload).expect("valid JSON frame");
        saw_text |= payload.contains("Let me look.");
        saw_call |=
            payload.contains(r#""functionCall""#) && payload.contains(r#""list_directory""#);
    }
    assert!(saw_text && saw_call, "missing text or functionCall:\n{sse}");
}

#[tokio::test]
async fn test_gemini_agent_non_stream_errors_and_count_tokens() {
    let fail = Arc::new(AtomicBool::new(false));
    let fail_clone = Arc::clone(&fail);

    let upstream = spawn_http_mock(move |_req| {
        let f = fail_clone.load(Ordering::Relaxed);
        async move {
            if f {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from_static(
                        br#"{"error":{"message":"model does not exist","type":"invalid_request_error"}}"#,
                    )))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"id":"c2","object":"chat.completion","model":"deepseek-chat","choices":[{"index":0,"message":{"role":"assistant","content":"plain answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":2,"total_tokens":7}}"#,
                )))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store)).await;
    store.set(Lease {
        token: "gemini-plain".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "deepseek-key".to_owned(),
        ..Lease::default()
    });

    let client = direct_client();
    let body = r#"{"contents":[{"role":"user","parts":[{"text":"hello there"}]}]}"#;

    let resp = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:generateContent",
            srv.url
        ))
        .header("x-goog-api-key", "gemini-plain")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let out = resp.text().await.unwrap();
    assert!(out.contains("plain answer") && out.contains(r#""candidates""#));

    let resp = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:countTokens",
            srv.url
        ))
        .header("x-goog-api-key", "gemini-plain")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let count: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert!(count["totalTokens"].as_i64().unwrap() >= 1);

    fail.store(true, Ordering::Relaxed);
    let resp = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:generateContent",
            srv.url
        ))
        .header("x-goog-api-key", "gemini-plain")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
    let err: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(err["error"]["status"], "INVALID_ARGUMENT");
    assert_eq!(err["error"]["message"], "model does not exist");

    let resp = client
        .post(format!(
            "{}/v1beta/models/deepseek-chat:embedContent",
            srv.url
        ))
        .header("x-goog-api-key", "gemini-plain")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
    assert!(
        resp.text()
            .await
            .unwrap()
            .contains(r#""status":"NOT_FOUND""#)
    );
}

#[tokio::test]
async fn test_claude_count_tokens_forwards_to_gemini() {
    let captured = Arc::new(Mutex::new((String::new(), String::new(), Vec::new())));
    let cap_clone = Arc::clone(&captured);

    let upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let key = req
                .headers()
                .get("x-goog-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
            *cap.lock().unwrap() = (path, key, body);

            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(br#"{"totalTokens":42}"#)))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store)).await;
    store.set(Lease {
        token: "claude-count".to_owned(),
        upstream_url: format!("{}/v1beta", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "gemini".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "google-key".to_owned(),
        ..Lease::default()
    });

    let resp = direct_client()
        .post(format!("{}/v1/messages/count_tokens", srv.url))
        .header("x-api-key", "claude-count")
        .body(r#"{"model":"gemini-3-pro-preview","tools":[{"name":"Read","input_schema":{"type":"object"}}],"messages":[{"role":"user","content":"count me"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(resp.text().await.unwrap().contains(r#""input_tokens":42"#));

    let (path, key, got_body) = captured.lock().unwrap().clone();
    assert_eq!(path, "/v1beta/models/gemini-3-pro-preview:countTokens");
    assert_eq!(key, "google-key");
    let body_str = String::from_utf8_lossy(&got_body);
    assert!(!body_str.contains("functionDeclarations"));
    assert!(!body_str.contains("generationConfig"));
    assert!(body_str.contains(r#""contents""#));
}

#[tokio::test]
async fn test_remaining_cross_protocol_pairs_matrix() {
    // Verifies Gemini -> Claude, Gemini -> OpenAI Responses, and OpenAI Chat -> Gemini/Claude/Responses.
    let upstream = spawn_http_mock(|req| async move {
        let path = req.uri().path().to_owned();
        if path.ends_with("/messages") {
            let sse = [
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4\",\"content\":[],\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"from-claude\"}}",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}",
            ]
            .join("\n\n")
                + "\n\n";
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap();
        }
        if path.ends_with("/responses") {
            let sse = [
                "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"model\":\"gpt-5\",\"status\":\"in_progress\"}}",
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"from-responses\"}",
                "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"gpt-5\",\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2,\"total_tokens\":7}}}",
            ]
            .join("\n\n")
                + "\n\n";
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap();
        }
        if path.contains(":streamGenerateContent") {
            let sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"from-gemini\"}]},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":2,\"totalTokenCount\":7},\"modelVersion\":\"gemini-2.5-pro\"}\n\n";
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Full::new(Bytes::from(sse)))
                .unwrap();
        }
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Full::new(Bytes::new()))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store)).await;
    let client = direct_client();

    // 1. Gemini -> Claude (stream)
    store.set(Lease {
        token: "g2c".to_owned(),
        upstream_url: upstream.url.clone(),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let r = client
        .post(format!(
            "{}/v1beta/models/claude-sonnet-4:streamGenerateContent?alt=sse",
            srv.url
        ))
        .header("x-goog-api-key", "g2c")
        .body(r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert!(r.text().await.unwrap().contains("from-claude"));

    // 2. Gemini -> OpenAI Responses (stream)
    store.set(Lease {
        token: "g2r".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "openai-response".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let r = client
        .post(format!(
            "{}/v1beta/models/gpt-5:streamGenerateContent?alt=sse",
            srv.url
        ))
        .header("x-goog-api-key", "g2r")
        .body(r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert!(r.text().await.unwrap().contains("from-responses"));

    // 3. OpenAI Chat -> Gemini (stream)
    store.set(Lease {
        token: "o2g".to_owned(),
        upstream_url: format!("{}/v1beta", upstream.url),
        agent_protocol: "openai".to_owned(),
        upstream_protocol: "gemini".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let r = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer o2g")
        .body(r#"{"model":"gemini-2.5-pro","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("from-gemini") && body.contains("data: [DONE]"));

    // 4. OpenAI Chat -> Claude (stream)
    store.set(Lease {
        token: "o2c".to_owned(),
        upstream_url: upstream.url.clone(),
        agent_protocol: "openai".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let r = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer o2c")
        .body(r#"{"model":"claude-sonnet-4","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("from-claude") && body.contains("data: [DONE]"));

    // 5. OpenAI Chat -> OpenAI Responses (stream)
    store.set(Lease {
        token: "o2r".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "openai".to_owned(),
        upstream_protocol: "openai-response".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let r = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer o2r")
        .body(r#"{"model":"gpt-5","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("from-responses") && body.contains("data: [DONE]"));
}
