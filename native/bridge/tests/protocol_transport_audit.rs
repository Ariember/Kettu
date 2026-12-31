use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};

use kettu_protocol_bridge::control::{BridgeOutMessage, ControlWriter, Lease, LeaseStore};
use kettu_protocol_bridge::proxy::TransportPool;
use kettu_protocol_bridge::server::{BridgeLimits, BridgeServer};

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

async fn spawn_bridge_with_limits(
    store: Arc<LeaseStore>,
    writer: Option<Arc<ControlWriter>>,
    limits: BridgeLimits,
) -> TestServer {
    let transports = Arc::new(TransportPool::new());
    let server = Arc::new(BridgeServer::with_limits(store, transports, writer, limits));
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

async fn spawn_bridge(store: Arc<LeaseStore>, writer: Option<Arc<ControlWriter>>) -> TestServer {
    spawn_bridge_with_limits(store, writer, BridgeLimits::default()).await
}

fn direct_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

fn parse_sse_frames(raw: &str) -> Vec<(Option<String>, String)> {
    let normalized = raw.replace("\r\n", "\n");
    let mut frames = Vec::new();
    for block in normalized.split("\n\n") {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        let mut event = None;
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(ev) = line.strip_prefix("event:") {
                event = Some(ev.trim().to_owned());
            } else if let Some(d) = line.strip_prefix("data:") {
                data_lines.push(d.trim().to_owned());
            }
        }
        if !data_lines.is_empty() {
            frames.push((event, data_lines.join("\n")));
        }
    }
    frames
}

#[tokio::test]
async fn test_interleaved_parallel_tool_calls_to_claude_responses_and_gemini() {
    let upstream = spawn_http_mock(|_req| async {
        // Interleaved parallel tool calls across indices 0 and 1, plus a third tool that reuses
        // index 0 with a brand-new call id (a quirk seen on some OpenAI-compatible gateways).
        let sse = [
            r#"data: {"id":"c-par","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"Read","arguments":"{\"path\":"}},{"index":1,"id":"call_b","type":"function","function":{"name":"Grep","arguments":"{\"query\":"}}]},"finish_reason":null}]}"#,
            r#"data: {"id":"c-par","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.rs\"}"}},{"index":1,"function":{"arguments":"\"foo\"}"}}]},"finish_reason":null}]}"#,
            r#"data: {"id":"c-par","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_c","type":"function","function":{"name":"Stat","arguments":"{\"path\":\"b.rs\"}"}}]},"finish_reason":null}]}"#,
            r#"data: {"id":"c-par","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":20,"completion_tokens":15,"total_tokens":35}}"#,
            "data: [DONE]",
        ]
        .join("\n\n")
            + "\n\n";

        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Full::new(Bytes::from(sse)))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    // 1. OpenAI Chat -> Claude: blocks must be emitted sequentially with valid JSON per tool.
    store.set(Lease {
        token: "par-claude".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "par-claude")
        .body(r#"{"model":"m","max_tokens":64,"stream":true,"messages":[{"role":"user","content":"go"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let claude_sse = resp.text().await.unwrap();
    let frames = parse_sse_frames(&claude_sse);

    let mut open_block: Option<u64> = None;
    let mut tool_args: HashMap<u64, (String, String, String)> = HashMap::new();
    let mut saw_stop = false;
    for (ev, data) in &frames {
        let v: Value = serde_json::from_str(data).unwrap();
        match ev.as_deref() {
            Some("content_block_start") => {
                assert!(
                    open_block.is_none(),
                    "Anthropic blocks must not overlap: {claude_sse}"
                );
                let idx = v["index"].as_u64().unwrap();
                open_block = Some(idx);
                if v["content_block"]["type"] == "tool_use" {
                    tool_args.insert(
                        idx,
                        (
                            v["content_block"]["id"].as_str().unwrap().to_owned(),
                            v["content_block"]["name"].as_str().unwrap().to_owned(),
                            String::new(),
                        ),
                    );
                }
            }
            Some("content_block_delta") => {
                let idx = v["index"].as_u64().unwrap();
                assert_eq!(open_block, Some(idx));
                if v["delta"]["type"] == "input_json_delta" {
                    tool_args
                        .get_mut(&idx)
                        .unwrap()
                        .2
                        .push_str(v["delta"]["partial_json"].as_str().unwrap());
                }
            }
            Some("content_block_stop") => {
                let idx = v["index"].as_u64().unwrap();
                assert_eq!(open_block, Some(idx));
                open_block = None;
            }
            Some("message_stop") => saw_stop = true,
            Some("error") => panic!("unexpected SSE error: {claude_sse}"),
            _ => {}
        }
    }
    assert!(saw_stop, "missing message_stop: {claude_sse}");
    assert_eq!(tool_args.len(), 3, "expected 3 tool blocks: {tool_args:?}");
    let mut by_id: HashMap<String, (String, Value)> = HashMap::new();
    for (_, (id, name, raw_args)) in tool_args {
        let parsed: Value = serde_json::from_str(&raw_args).expect("valid tool JSON");
        by_id.insert(id, (name, parsed));
    }
    assert_eq!(by_id["call_a"].0, "Read");
    assert_eq!(by_id["call_a"].1["path"], "a.rs");
    assert_eq!(by_id["call_b"].0, "Grep");
    assert_eq!(by_id["call_b"].1["query"], "foo");
    assert_eq!(by_id["call_c"].0, "Stat");
    assert_eq!(by_id["call_c"].1["path"], "b.rs");

    // 2. OpenAI Chat -> OpenAI Responses: all 3 function_call items complete in response.completed.
    store.set(Lease {
        token: "par-resp".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "openai-response".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let resp = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer par-resp")
        .body(r#"{"model":"m","stream":true,"input":"go"}"#)
        .send()
        .await
        .unwrap();
    let resp_sse = resp.text().await.unwrap();
    let completed = parse_sse_frames(&resp_sse)
        .into_iter()
        .find(|(ev, _)| ev.as_deref() == Some("response.completed"))
        .map(|(_, d)| serde_json::from_str::<Value>(&d).unwrap())
        .expect("response.completed frame");
    let output = completed["response"]["output"].as_array().unwrap();
    assert_eq!(output.len(), 3, "expected 3 output items: {output:?}");

    // 3. OpenAI Chat -> Gemini: all 3 functionCall parts emitted with valid args objects.
    store.set(Lease {
        token: "par-gemini".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let resp = client
        .post(format!(
            "{}/v1beta/models/m:streamGenerateContent?alt=sse",
            srv.url
        ))
        .header("x-goog-api-key", "par-gemini")
        .body(r#"{"contents":[{"role":"user","parts":[{"text":"go"}]}]}"#)
        .send()
        .await
        .unwrap();
    let gem_sse = resp.text().await.unwrap();
    let mut gem_calls = Vec::new();
    for (_, data) in parse_sse_frames(&gem_sse) {
        let v: Value = serde_json::from_str(&data).unwrap();
        if let Some(parts) = v["candidates"][0]["content"]["parts"].as_array() {
            for p in parts {
                if let Some(fc) = p.get("functionCall") {
                    gem_calls.push(fc["name"].as_str().unwrap().to_owned());
                }
            }
        }
    }
    assert_eq!(gem_calls, vec!["Read", "Grep", "Stat"]);
    assert!(events.events().is_empty());
}

#[tokio::test]
async fn test_zero_arg_tool_and_responses_custom_delta_and_claude_usage_totals() {
    let upstream = spawn_http_mock(|req| async move {
        let path = req.uri().path().to_owned();
        if path.ends_with("/messages") {
            // Claude upstream: zero-arg tool_use + message_start(input=15) + message_delta(output=5)
            let sse = [
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_zero\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4\",\"content\":[],\"usage\":{\"input_tokens\":15,\"output_tokens\":1}}}",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_zero\",\"name\":\"get_time\",\"input\":{}}}",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}",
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
            // Responses upstream using custom_tool_call_input.delta/.done + function_call_arguments.done (no delta)
            let sse = [
                "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r_delta\",\"model\":\"gpt-5\",\"status\":\"in_progress\"}}",
                "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"ctc_1\",\"type\":\"custom_tool_call\",\"status\":\"in_progress\",\"call_id\":\"call_c1\",\"name\":\"apply_patch\",\"input\":\"\"}}",
                "event: response.custom_tool_call_input.delta\ndata: {\"type\":\"response.custom_tool_call_input.delta\",\"output_index\":0,\"delta\":\"*** Begin\\n\"}",
                "event: response.custom_tool_call_input.delta\ndata: {\"type\":\"response.custom_tool_call_input.delta\",\"output_index\":0,\"delta\":\"*** End\"}",
                "event: response.custom_tool_call_input.done\ndata: {\"type\":\"response.custom_tool_call_input.done\",\"output_index\":0,\"input\":\"*** Begin\\n*** End\"}",
                "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"ctc_1\",\"type\":\"custom_tool_call\",\"status\":\"completed\",\"call_id\":\"call_c1\",\"name\":\"apply_patch\"}}",
                "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"id\":\"fc_2\",\"type\":\"function_call\",\"status\":\"in_progress\",\"call_id\":\"call_f2\",\"name\":\"Read\",\"arguments\":\"\"}}",
                "event: response.function_call_arguments.done\ndata: {\"type\":\"response.function_call_arguments.done\",\"output_index\":1,\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}",
                "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"fc_2\",\"type\":\"function_call\",\"status\":\"completed\",\"call_id\":\"call_f2\",\"name\":\"Read\"}}",
                "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r_delta\",\"model\":\"gpt-5\",\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":8,\"total_tokens\":20}}}",
            ]
            .join("\n\n")
                + "\n\n";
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
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    let client = direct_client();

    // 1. Claude -> OpenAI Chat: zero-arg tool produces "{}" and usage.total_tokens == 20 (15 + 5).
    store.set(Lease {
        token: "c2o-zero".to_owned(),
        upstream_url: upstream.url.clone(),
        agent_protocol: "openai".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let resp = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer c2o-zero")
        .body(r#"{"model":"claude-sonnet-4","stream":true,"messages":[{"role":"user","content":"time"}]}"#)
        .send()
        .await
        .unwrap();
    let sse = resp.text().await.unwrap();
    let frames = parse_sse_frames(&sse);
    let mut accumulated_args = String::new();
    let mut final_usage: Option<Value> = None;
    let mut saw_done = false;
    for (_, data) in frames {
        if data == "[DONE]" {
            saw_done = true;
            continue;
        }
        let v: Value = serde_json::from_str(&data).unwrap();
        if let Some(tcs) = v["choices"][0]["delta"]["tool_calls"].as_array() {
            for tc in tcs {
                if let Some(a) = tc["function"]["arguments"].as_str() {
                    accumulated_args.push_str(a);
                }
            }
        }
        if let Some(u) = v.get("usage") {
            final_usage = Some(u.clone());
        }
    }
    assert!(saw_done);
    assert_eq!(accumulated_args, "{}");
    let u = final_usage.expect("usage chunk");
    assert_eq!(u["prompt_tokens"], 15);
    assert_eq!(u["completion_tokens"], 5);
    assert_eq!(u["total_tokens"], 20);

    // 2. Responses (custom_tool_call_input.delta + function_call_arguments.done) -> Claude
    store.set(Lease {
        token: "r2c-custom".to_owned(),
        upstream_url: format!("{}/v1", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai-response".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "r2c-custom")
        .body(r#"{"model":"gpt-5","max_tokens":64,"stream":true,"messages":[{"role":"user","content":"patch"}]}"#)
        .send()
        .await
        .unwrap();
    let sse = resp.text().await.unwrap();
    let frames = parse_sse_frames(&sse);
    let mut partial_by_idx: HashMap<u64, String> = HashMap::new();
    let mut saw_stop = false;
    for (ev, data) in frames {
        let v: Value = serde_json::from_str(&data).unwrap();
        if ev.as_deref() == Some("content_block_delta") && v["delta"]["type"] == "input_json_delta"
        {
            let idx = v["index"].as_u64().unwrap();
            partial_by_idx
                .entry(idx)
                .or_default()
                .push_str(v["delta"]["partial_json"].as_str().unwrap());
        } else if ev.as_deref() == Some("message_stop") {
            saw_stop = true;
        }
    }
    assert!(saw_stop, "missing message_stop: {sse}");
    let tool0: Value = serde_json::from_str(&partial_by_idx[&0]).unwrap();
    let tool1: Value = serde_json::from_str(&partial_by_idx[&1]).unwrap();
    assert_eq!(tool0["input"], "*** Begin\n*** End");
    assert_eq!(tool1["path"], "Cargo.toml");
}

#[tokio::test]
async fn test_finish_frames_without_done_empty_streams_and_truncated_tool_json() {
    let upstream = spawn_http_mock(|req| async move {
        let mode = req
            .headers()
            .get("x-mode")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let body = match mode.as_str() {
            "openai-no-done-max-tokens" => [
                r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"cut off"},"finish_reason":null}]}"#,
                r#"data: {"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"length"}],"usage":{"prompt_tokens":8,"completion_tokens":4,"total_tokens":12}}"#,
            ]
            .join("\n\n")
                + "\n\n",
            "done-only" => "data: [DONE]\n\n".to_owned(),
            "garbage-json" => "data: {\"unrelated\":true}\n\n".to_owned(),
            "empty-claude" => ": keepalive\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n".to_owned(),
            "truncated-tool-openai" => [
                r#"data: {"id":"c2","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_bad","type":"function","function":{"name":"Read","arguments":"{\"path\":\"unterminated"}}]},"finish_reason":"tool_calls"}]}"#,
                "data: [DONE]",
            ]
            .join("\n\n")
                + "\n\n",
            "truncated-tool-claude" => [
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_bad\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"m\",\"content\":[],\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_bad\",\"name\":\"Read\",\"input\":{}}}",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"unterminated\"}}",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}",
            ]
            .join("\n\n")
                + "\n\n",
            _ => String::new(),
        };
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .body(Full::new(Bytes::from(body)))
            .unwrap()
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    let set_case = |tok: &str, agent: &str, up: &str, mode: &str| {
        let mut headers = HashMap::new();
        headers.insert("X-Mode".to_owned(), mode.to_owned());
        store.set(Lease {
            token: tok.to_owned(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: agent.to_owned(),
            upstream_protocol: up.to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: "k".to_owned(),
            headers,
            proxy_url: String::new(),
        });
    };

    // 1. OpenAI EOF without [DONE] + length -> Responses emits response.incomplete cleanly.
    set_case(
        "no-done-resp",
        "openai-response",
        "openai",
        "openai-no-done-max-tokens",
    );
    let body = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer no-done-resp")
        .body(r#"{"model":"m","stream":true,"input":"hi"}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("cut off"), "{body}");
    assert!(body.contains("event: response.incomplete"), "{body}");
    assert!(body.contains("max_output_tokens"), "{body}");

    // 2. [DONE]-only stream must fail with no convertible events.
    set_case("done-only", "claude", "openai", "done-only");
    let body = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "done-only")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("no convertible events"),
        "{body}"
    );

    // 3. Garbage JSON stream (no OpenAI choices/usage) must fail with no convertible events.
    set_case("garbage", "claude", "openai", "garbage-json");
    let body = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "garbage")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("no convertible events"),
        "{body}"
    );

    // 4. Claude ping-only/empty stream -> OpenAI must NOT fabricate empty [DONE], must emit error.
    set_case("empty-claude", "openai", "claude", "empty-claude");
    let body = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer empty-claude")
        .body(r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("no convertible events"),
        "{body}"
    );
    assert!(!body.contains("data: [DONE]"), "{body}");

    // 5. Truncated tool JSON -> Responses and OpenAI emitters both fail with SSE error.
    set_case(
        "trunc-resp",
        "openai-response",
        "openai",
        "truncated-tool-openai",
    );
    let body = client
        .post(format!("{}/v1/responses", srv.url))
        .header("authorization", "Bearer trunc-resp")
        .body(r#"{"model":"m","stream":true,"input":"hi"}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("invalid JSON arguments"),
        "{body}"
    );
    assert!(!body.contains("response.completed"), "{body}");

    set_case("trunc-oai", "openai", "claude", "truncated-tool-claude");
    let body = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer trunc-oai")
        .body(r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("invalid JSON arguments"),
        "{body}"
    );
    assert!(!body.contains("data: [DONE]"), "{body}");

    let emitted = events.events();
    assert_eq!(emitted.len(), 5, "got events: {emitted:?}");
    for ev in emitted {
        assert_eq!(ev.stage.as_deref(), Some("stream"));
    }
}

#[tokio::test]
async fn test_json_error_frames_multiline_nested_responses_and_gemini_array() {
    let upstream = spawn_http_mock(|req| async move {
        let mode = req
            .headers()
            .get("x-mode")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        match mode.as_str() {
            "responses-failed-sse" => {
                let sse = "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"r1\",\"status\":\"failed\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"Rate limit hit for sk-nest-secret\"}}}\n\n";
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Full::new(Bytes::from(sse)))
                    .unwrap()
            }
            "multiline-bare-json" => {
                let body = "{\n  \"error\": {\n    \"code\": 429,\n    \"message\": \"Quota exceeded for sk-nest-secret\",\n    \"status\": \"RESOURCE_EXHAUSTED\"\n  }\n}\n";
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Full::new(Bytes::from(body)))
                    .unwrap()
            }
            "gemini-array-http" => {
                let body = r#"[{"error":{"code":429,"message":"Array quota exceeded sk-nest-secret","status":"RESOURCE_EXHAUSTED"}}]"#;
                Response::builder()
                    .status(StatusCode::TOO_MANY_REQUESTS)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from(body)))
                    .unwrap()
            }
            "responses-failed-nonstream" => {
                let body = r#"{"id":"r2","object":"response","status":"failed","error":{"message":"Model overloaded sk-nest-secret"}}"#;
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from(body)))
                    .unwrap()
            }
            _ => Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Full::new(Bytes::new()))
                .unwrap(),
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    let set_case = |tok: &str, agent: &str, up: &str, mode: &str| {
        let mut headers = HashMap::new();
        headers.insert("X-Mode".to_owned(), mode.to_owned());
        store.set(Lease {
            token: tok.to_owned(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: agent.to_owned(),
            upstream_protocol: up.to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: "sk-nest-secret".to_owned(),
            headers,
            proxy_url: String::new(),
        });
    };

    // 1. response.failed extracts nested response.error.message and redacts secret.
    set_case(
        "e-rfail",
        "claude",
        "openai-response",
        "responses-failed-sse",
    );
    let body = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "e-rfail")
        .body(r#"{"model":"gpt-5","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("Rate limit hit for [REDACTED]"), "{body}");
    assert!(!body.contains("sk-nest-secret"), "{body}");

    // 2. Pretty-printed multi-line bare JSON error on 200 text/event-stream extracts message, not "{".
    set_case("e-multi", "claude", "gemini", "multiline-bare-json");
    let body = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "e-multi")
        .body(r#"{"model":"gemini-2.5-pro","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("Quota exceeded for [REDACTED]"), "{body}");
    assert!(!body.contains("sk-nest-secret"), "{body}");

    // 3. Gemini array-wrapped HTTP 429 error extracts message cleanly.
    set_case("e-arr", "claude", "gemini", "gemini-array-http");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "e-arr")
        .body(r#"{"model":"gemini-2.5-pro","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 429);
    let body = resp.text().await.unwrap();
    assert!(body.contains("Array quota exceeded [REDACTED]"), "{body}");
    assert!(!body.contains("sk-nest-secret"), "{body}");

    // 4. Non-stream Responses 200 with status="failed" returns 502 with redacted error.
    set_case(
        "e-nsfail",
        "claude",
        "openai-response",
        "responses-failed-nonstream",
    );
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "e-nsfail")
        .body(r#"{"model":"gpt-5","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let body = resp.text().await.unwrap();
    assert!(body.contains("Model overloaded [REDACTED]"), "{body}");
    assert!(!body.contains("sk-nest-secret"), "{body}");
}

#[tokio::test]
async fn test_split_tcp_chunks_utf8_crlf_and_multiline_data() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut req_buf = [0u8; 4096];
        let _ = stream.read(&mut req_buf).await;

        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
        let _ = stream.write_all(header.as_bytes()).await;

        // Payload includes:
        // - SSE comment + empty data keepalive + id/retry lines
        // - Multi-line `data:` JSON frame with CRLF endings and multi-byte UTF-8 ("你好🚀")
        // - Split across tiny 1-to-3-byte TCP chunks so UTF-8 sequences and \r\n are cut mid-sequence
        let payload = concat!(
            ": keepalive comment\r\n\r\n",
            "data: \r\n\r\n",
            "id: 1\r\nretry: 1000\r\n",
            "data: {\"id\":\"c-split\",\"object\":\"chat.completion.chunk\",\"created\":1,\r\n",
            "data: \"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"你好🚀\"},\"finish_reason\":null}]}\r\n",
            "\r\n",
            "data: {\"id\":\"c-split\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\r\n",
            "\r\n",
            "data: [DONE]\r\n\r\n"
        );
        let bytes = payload.as_bytes();
        let mut i = 0;
        let step_pattern = [1usize, 2, 1, 3, 1, 2];
        let mut step_idx = 0;
        while i < bytes.len() {
            let step = step_pattern[step_idx % step_pattern.len()];
            step_idx += 1;
            let end = (i + step).min(bytes.len());
            let slice = &bytes[i..end];
            let chunk_hdr = format!("{:x}\r\n", slice.len());
            if stream.write_all(chunk_hdr.as_bytes()).await.is_err()
                || stream.write_all(slice).await.is_err()
                || stream.write_all(b"\r\n").await.is_err()
            {
                return;
            }
            let _ = stream.flush().await;
            i = end;
        }
        let _ = stream.write_all(b"0\r\n\r\n").await;
        let _ = stream.flush().await;
    });

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge(Arc::clone(&store), None).await;
    store.set(Lease {
        token: "tok-split".to_owned(),
        upstream_url: format!("http://{upstream_addr}/v1"),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });

    let resp = direct_client()
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "tok-split")
        .body(r#"{"model":"m","max_tokens":32,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("你好🚀"),
        "UTF-8 corrupted across split TCP chunks: {body}"
    );
    assert!(body.contains("event: message_stop"), "{body}");
    assert!(!body.contains("event: error"), "{body}");
}

#[tokio::test]
async fn test_request_response_models_count_and_sse_size_limits() {
    let upstream = spawn_http_mock(|req| async move {
        let path = req.uri().path().to_owned();
        let mode = req
            .headers()
            .get("x-mode")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if path.ends_with("/models") {
            let big = format!(r#"{{"data":[{{"id":"{}"}}]}}"#, "m".repeat(512));
            return Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(big)))
                .unwrap();
        }
        if path.ends_with("/count_tokens") {
            // 401 body larger than max_count_tokens_body_bytes must STILL propagate 401.
            let big_err = format!(r#"{{"error":{{"message":"denied {}"}}}}"#, "x".repeat(400));
            return Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from(big_err)))
                .unwrap();
        }
        match mode.as_str() {
            "big-nonstream" => {
                let big = format!(
                    r#"{{"id":"c1","object":"chat.completion","model":"m","choices":[{{"index":0,"message":{{"role":"assistant","content":"{}"}},"finish_reason":"stop"}}]}}"#,
                    "a".repeat(600)
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from(big)))
                    .unwrap()
            }
            "big-sse-line" => {
                let line = format!(
                    "data: {{\"id\":\"c1\",\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\n\n",
                    "b".repeat(400)
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Full::new(Bytes::from(line)))
                    .unwrap()
            }
            "big-sse-multiline" => {
                // Each line is < 256 bytes, but combined multi-line data frame exceeds 256 bytes.
                let mut frame = String::new();
                for _ in 0..5 {
                    frame.push_str("data: ");
                    frame.push_str(&"c".repeat(80));
                    frame.push('\n');
                }
                frame.push('\n');
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Full::new(Bytes::from(frame)))
                    .unwrap()
            }
            _ => Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(br#"{"ok":true}"#)))
                .unwrap(),
        }
    })
    .await;

    let limits = BridgeLimits {
        max_request_body_bytes: 512,
        max_error_body_bytes: 256,
        max_sse_line_bytes: 256,
        max_models_body_bytes: 256,
        max_count_tokens_body_bytes: 128,
    };

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge_with_limits(Arc::clone(&store), Some(writer), limits).await;
    let client = direct_client();

    let set_case = |tok: &str, up_proto: &str, mode: &str| {
        let mut headers = HashMap::new();
        if !mode.is_empty() {
            headers.insert("X-Mode".to_owned(), mode.to_owned());
        }
        store.set(Lease {
            token: tok.to_owned(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: "claude".to_owned(),
            upstream_protocol: up_proto.to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: "k".to_owned(),
            headers,
            proxy_url: String::new(),
        });
    };

    // 1. Oversized request body -> 400.
    set_case("lim-req", "openai", "");
    let oversized_req = format!(
        r#"{{"model":"m","max_tokens":16,"messages":[{{"role":"user","content":"{}"}}]}}"#,
        "z".repeat(600)
    );
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "lim-req")
        .body(oversized_req)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);

    // 2. Oversized non-stream upstream response -> 502 + conversion_error("response").
    set_case("lim-ns", "openai", "big-nonstream");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "lim-ns")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);

    // 3. Oversized /v1/models upstream body -> 502.
    let resp = client
        .get(format!("{}/v1/models", srv.url))
        .header("x-api-key", "lim-req")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);

    // 4. Oversized single SSE line -> SSE error + conversion_error("stream").
    set_case("lim-sse-line", "openai", "big-sse-line");
    let body = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "lim-sse-line")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("exceeded limit"),
        "{body}"
    );

    // 5. Oversized cumulative multi-line SSE frame -> SSE error + conversion_error("stream").
    set_case("lim-sse-multi", "openai", "big-sse-multiline");
    let body = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "lim-sse-multi")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: error") && body.contains("exceeded limit"),
        "{body}"
    );

    // 6. count_tokens 401 with body larger than max_count_tokens_body_bytes still returns 401.
    set_case("lim-count-401", "claude", "");
    let resp = client
        .post(format!("{}/v1/messages/count_tokens", srv.url))
        .header("x-api-key", "lim-count-401")
        .body(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 401);

    let emitted = events.events();
    assert_eq!(emitted.len(), 3, "got events: {emitted:?}");
    assert_eq!(emitted[0].stage.as_deref(), Some("response"));
    assert_eq!(emitted[1].stage.as_deref(), Some("stream"));
    assert_eq!(emitted[2].stage.as_deref(), Some("stream"));
}

#[tokio::test]
async fn test_pre_header_cancellation_and_passthrough_abrupt_eof() {
    // Part A: Client cancels BEFORE upstream sends HTTP response headers -> upstream closes promptly
    // and no bogus conversion_error is emitted.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = listener.local_addr().unwrap();
    let upstream_received = Arc::new(Notify::new());
    let upstream_closed = Arc::new(Notify::new());
    let rx_notify = Arc::clone(&upstream_received);
    let close_notify = Arc::clone(&upstream_closed);

    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        rx_notify.notify_one();
        // Hold without writing response headers until peer closes the TCP connection.
        let mut probe = [0u8; 64];
        loop {
            match stream.read(&mut probe).await {
                Ok(0) | Err(_) => {
                    close_notify.notify_one();
                    return;
                }
                Ok(_) => {}
            }
        }
    });

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;

    store.set(Lease {
        token: "tok-pre-cancel".to_owned(),
        upstream_url: format!("http://{slow_addr}/v1"),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });

    let client = direct_client();
    let req_fut = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "tok-pre-cancel")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send();

    let handle = tokio::spawn(req_fut);
    tokio::time::timeout(Duration::from_secs(3), upstream_received.notified())
        .await
        .expect("upstream should receive request");
    handle.abort();
    let _ = handle.await;

    tokio::time::timeout(Duration::from_secs(3), upstream_closed.notified())
        .await
        .expect("upstream socket should close promptly after pre-header cancellation");

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        events.events().is_empty(),
        "pre-header cancellation must not emit conversion_error: {:?}",
        events.events()
    );

    // Part B: Same-protocol pass-through stream where upstream drops TCP mid-chunked-body ->
    // client must observe a body read error, NOT a clean EOF.
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let drop_addr = listener2.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener2.accept().await else {
            return;
        };
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
        let _ = stream.write_all(header.as_bytes()).await;
        let first = "data: {\"partial\":1}\n\n";
        let chunk = format!("{:x}\r\n{first}\r\n", first.len());
        let _ = stream.write_all(chunk.as_bytes()).await;
        let _ = stream.flush().await;
        // Close socket without writing the 0\r\n\r\n chunked terminator.
        drop(stream);
    });

    store.set(Lease {
        token: "tok-pass-drop".to_owned(),
        upstream_url: format!("http://{drop_addr}/v1"),
        agent_protocol: "openai".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });

    let resp = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer tok-pass-drop")
        .body(r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body_res = resp.text().await;
    assert!(
        body_res.is_err(),
        "truncated pass-through stream must surface a body error instead of clean EOF: {body_res:?}"
    );
}

#[tokio::test]
async fn test_credential_hiding_across_models_proxy_query_and_custom_headers() {
    let seen_upstream = Arc::new(Mutex::new((String::new(), String::new(), String::new())));
    let seen_clone = Arc::clone(&seen_upstream);

    let upstream = spawn_http_mock(move |req| {
        let seen = Arc::clone(&seen_clone);
        async move {
            let path = req.uri().path().to_owned();
            let query = req.uri().query().unwrap_or("").to_owned();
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
            *seen.lock().unwrap() = (query, auth, xkey);

            if path.ends_with("/models") {
                return Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from_static(
                        br#"{"error":{"message":"Bad upstream key sk-models-secret and custom-hdr-secret"}}"#,
                    )))
                    .unwrap();
            }

            Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(
                    br#"{"error":{"message":"Rejected key query-secret-999 and custom-hdr-secret"}}"#,
                )))
                .unwrap()
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge(Arc::clone(&store), Some(writer)).await;
    let client = direct_client();

    // 1. /models 401 redacts api_key and sensitive custom auth header.
    let mut hdrs = HashMap::new();
    hdrs.insert(
        "Authorization".to_owned(),
        "Bearer custom-hdr-secret".to_owned(),
    );
    store.set(Lease {
        token: "sess-tok-models".to_owned(),
        upstream_url: format!("{}/v1?api_key=query-secret-999", upstream.url),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "sk-models-secret".to_owned(),
        headers: hdrs,
        proxy_url: String::new(),
    });

    let resp = client
        .get(format!("{}/v1/models?key=sess-tok-models", srv.url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 401);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("sk-models-secret"), "leaked api_key: {body}");
    assert!(
        !body.contains("custom-hdr-secret"),
        "leaked custom auth header: {body}"
    );
    assert!(body.contains("[REDACTED]"), "{body}");

    // Ensure session token from client ?key= was NEVER forwarded to upstream query or headers.
    let (up_query, up_auth, up_xkey) = seen_upstream.lock().unwrap().clone();
    assert!(!up_query.contains("sess-tok-models"));
    assert!(!up_auth.contains("sess-tok-models"));
    assert!(!up_xkey.contains("sess-tok-models"));

    // 2. Inference 400 redacts upstream query api_key and custom auth header in both HTTP & control event.
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "sess-tok-models")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
    let body = resp.text().await.unwrap();
    assert!(!body.contains("query-secret-999"), "{body}");
    assert!(!body.contains("custom-hdr-secret"), "{body}");

    // 3. Unreachable proxy URL with embedded credentials must not leak proxy password.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);

    store.set(Lease {
        token: "sess-tok-proxy".to_owned(),
        upstream_url: "http://remote-provider.invalid/v1".to_owned(),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "sk-proxy-test".to_owned(),
        headers: HashMap::new(),
        proxy_url: format!("http://proxyuser:super-proxy-pass@127.0.0.1:{dead_port}"),
    });
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "sess-tok-proxy")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let body = resp.text().await.unwrap();
    assert!(
        !body.contains("super-proxy-pass"),
        "leaked proxy pass: {body}"
    );
    assert!(!body.contains("sk-proxy-test"), "leaked api key: {body}");

    for ev in events.events() {
        let d = ev.detail.unwrap_or_default();
        assert!(!d.contains("query-secret-999"), "{d}");
        assert!(!d.contains("custom-hdr-secret"), "{d}");
        assert!(!d.contains("super-proxy-pass"), "{d}");
    }
}
