use std::collections::HashMap;
use std::convert::Infallible;
use std::io::{self, Write as _};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{Notify, oneshot, watch};

use kettu_protocol_bridge::control::{
    BridgeOutMessage, ControlWriter, Lease, LeaseStore, run_control_script,
};
use kettu_protocol_bridge::proxy::TransportPool;
use kettu_protocol_bridge::server::BridgeServer;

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

async fn spawn_bridge_with_shutdown(
    store: Arc<LeaseStore>,
    writer: Option<Arc<ControlWriter>>,
    shutdown_rx: Option<watch::Receiver<bool>>,
) -> TestServer {
    let transports = Arc::new(TransportPool::new());
    let mut srv_inner = BridgeServer::new(store, transports, writer);
    if let Some(rx) = shutdown_rx {
        srv_inner = srv_inner.with_shutdown(rx);
    }
    let server = Arc::new(srv_inner);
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

fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn deflate_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn brotli_compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut writer = brotli::CompressorWriter::new(&mut out, 4096, 4, 22);
    writer.write_all(data).unwrap();
    writer.flush().unwrap();
    drop(writer);
    out
}

#[tokio::test]
async fn test_binary_exits_on_stdout_errors_while_stdin_stays_open() {
    let bin = env!("CARGO_BIN_EXE_kettu-protocol-bridge");

    // 1. Stdout closed before `ready` while stdin remains open must not hang.
    let mut child1 = Command::new(bin)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _open_stdin1 = child1.stdin.take().unwrap();
    drop(child1.stdout.take());
    let status1 = tokio::time::timeout(Duration::from_secs(3), child1.wait())
        .await
        .expect("bridge hung when stdout closed before ready with open stdin")
        .unwrap();
    assert_eq!(status1.code(), Some(0));

    // 2. Stdout closed after `ready` while stdin remains open; next control write triggers shutdown.
    let mut child2 = Command::new(bin)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut open_stdin2 = child2.stdin.take().unwrap();
    let stdout2 = child2.stdout.take().unwrap();
    let mut reader2 = BufReader::new(stdout2);
    let mut ready_line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader2.read_line(&mut ready_line))
        .await
        .unwrap()
        .unwrap();
    let ready: BridgeOutMessage = serde_json::from_str(ready_line.trim()).unwrap();
    assert_eq!(ready.msg_type, "ready");
    let addr = format!("{}:{}", ready.host.unwrap(), ready.port.unwrap());

    // Close stdout pipe while keeping stdin open, then send an invalid control line so the bridge
    // attempts to write an error event to stdout.
    drop(reader2);
    open_stdin2.write_all(b"{invalid-json\n").await.unwrap();
    open_stdin2.flush().await.unwrap();

    let status2 = tokio::time::timeout(Duration::from_secs(3), child2.wait())
        .await
        .expect("bridge hung after post-ready stdout broken pipe with open stdin")
        .unwrap();
    assert_eq!(status2.code(), Some(0));
    assert!(
        TcpStream::connect(&addr).await.is_err(),
        "bridge listener should be closed after stdout-triggered shutdown"
    );
}

#[tokio::test]
async fn test_binary_shutdown_cancels_inflight_call_with_open_stdin() {
    let bin = env!("CARGO_BIN_EXE_kettu-protocol-bridge");

    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let upstream_hit = Arc::new(Notify::new());
    let upstream_closed = Arc::new(Notify::new());
    let hit_tx = Arc::clone(&upstream_hit);
    let closed_tx = Arc::clone(&upstream_closed);

    tokio::spawn(async move {
        let Ok((mut stream, _)) = upstream.accept().await else {
            return;
        };
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        hit_tx.notify_one();
        // Hold open without writing headers until bridge cancels the call.
        let mut probe = [0u8; 64];
        loop {
            match stream.read(&mut probe).await {
                Ok(0) | Err(_) => {
                    closed_tx.notify_one();
                    return;
                }
                Ok(_) => {}
            }
        }
    });

    let mut child = Command::new(bin)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    let mut open_stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready_line = tokio::time::timeout(Duration::from_secs(5), stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("ready line");
    let ready: BridgeOutMessage = serde_json::from_str(&ready_line).unwrap();
    let host = ready.host.unwrap();
    let port = ready.port.unwrap();
    let origin = format!("http://{host}:{port}");

    let lease_cmd = format!(
        r#"{{"type":"lease_set","token":"cancel-tok","upstreamUrl":"http://{upstream_addr}/v1","agentProtocol":"claude","upstreamProtocol":"openai","authKind":"bearer","apiKey":"k"}}"#
    );
    open_stdin
        .write_all(format!("{lease_cmd}\n").as_bytes())
        .await
        .unwrap();
    open_stdin.flush().await.unwrap();

    // Wait briefly until the lease is active (first request won't 401 once applied).
    let client = direct_client();
    let req_origin = origin.clone();
    let req_task = tokio::spawn(async move {
        for _ in 0..20 {
            let resp = client
                .post(format!("{req_origin}/v1/messages"))
                .header("x-api-key", "cancel-tok")
                .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
                .send()
                .await;
            match resp {
                Ok(r) if r.status().as_u16() == 401 => {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                other => return other,
            }
        }
        panic!("lease never became active");
    });

    tokio::time::timeout(Duration::from_secs(3), upstream_hit.notified())
        .await
        .expect("upstream should receive in-flight request");

    // Send shutdown while keeping stdin open.
    open_stdin
        .write_all(b"{\"type\":\"shutdown\"}\n")
        .await
        .unwrap();
    open_stdin.flush().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), upstream_closed.notified())
        .await
        .expect("in-flight upstream call should be cancelled promptly on shutdown");

    let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .expect("bridge should exit promptly with stdin still open")
        .unwrap();
    assert_eq!(status.code(), Some(0));

    let _ = tokio::time::timeout(Duration::from_secs(2), req_task).await;
    assert!(
        TcpStream::connect(format!("{host}:{port}")).await.is_err(),
        "listener must be closed after shutdown"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_binary_sigterm_and_sigint_exit_with_open_stdin() {
    let bin = env!("CARGO_BIN_EXE_kettu-protocol-bridge");

    for sig in ["-TERM", "-INT"] {
        let mut child = Command::new(bin)
            .args(["--host", "127.0.0.1", "--port", "0"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id().expect("child pid");
        let _open_stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready_line = tokio::time::timeout(Duration::from_secs(5), stdout.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("ready line");
        let ready: BridgeOutMessage = serde_json::from_str(&ready_line).unwrap();
        assert_eq!(ready.msg_type, "ready");

        let kill_status = Command::new("kill")
            .args([sig, &pid.to_string()])
            .status()
            .await
            .unwrap();
        assert!(kill_status.success());

        let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .unwrap_or_else(|_| panic!("bridge hung on {sig} while stdin remained open"))
            .unwrap();
        assert_eq!(status.code(), Some(0));
    }
}

#[tokio::test]
async fn test_bridge_server_shutdown_cancels_inflight_nonstream_and_sse() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let req_count = Arc::new(AtomicUsize::new(0));
    let hit_notify = Arc::new(Notify::new());
    let close_notify = Arc::new(Notify::new());

    let rc = Arc::clone(&req_count);
    let hn = Arc::clone(&hit_notify);
    let cn = Arc::clone(&close_notify);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = upstream.accept().await else {
                break;
            };
            let idx = rc.fetch_add(1, Ordering::SeqCst);
            let hn = Arc::clone(&hn);
            let cn = Arc::clone(&cn);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                if idx == 1 {
                    // Send SSE headers + one frame, then stall until cancelled.
                    let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
                    let first = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":null}]}\n\n";
                    let chunk = format!("{:x}\r\n{first}\r\n", first.len());
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(chunk.as_bytes()).await;
                    let _ = stream.flush().await;
                }
                hn.notify_one();
                let mut probe = [0u8; 64];
                loop {
                    match stream.read(&mut probe).await {
                        Ok(0) | Err(_) => {
                            cn.notify_one();
                            return;
                        }
                        Ok(_) => {}
                    }
                }
            });
        }
    });

    // Case A: non-stream inference cancelled by server shutdown returns 503 with no conversion_error.
    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let srv = spawn_bridge_with_shutdown(Arc::clone(&store), Some(writer), Some(shutdown_rx)).await;
    store.set(Lease {
        token: "tok-shut".to_owned(),
        upstream_url: format!("http://{upstream_addr}/v1"),
        agent_protocol: "claude".to_owned(),
        upstream_protocol: "openai".to_owned(),
        auth_kind: "bearer".to_owned(),
        api_key: "k".to_owned(),
        ..Lease::default()
    });

    let client = direct_client();
    let url = format!("{}/v1/messages", srv.url);
    let resp_task = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .post(url)
                .header("x-api-key", "tok-shut")
                .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
                .send()
                .await
                .unwrap()
        }
    });

    tokio::time::timeout(Duration::from_secs(3), hit_notify.notified())
        .await
        .unwrap();
    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), close_notify.notified())
        .await
        .expect("non-stream upstream should close on shutdown");
    let resp = tokio::time::timeout(Duration::from_secs(2), resp_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status().as_u16(), 503);
    assert!(events.events().is_empty(), "got: {:?}", events.events());

    // Case B: active SSE stream cancelled by server shutdown closes upstream without error event.
    let events2 = SharedBuffer::default();
    let writer2 = Arc::new(ControlWriter::new(events2.clone()));
    let (shutdown_tx2, shutdown_rx2) = watch::channel(false);
    let srv2 =
        spawn_bridge_with_shutdown(Arc::clone(&store), Some(writer2), Some(shutdown_rx2)).await;

    let mut sse_resp = client
        .post(format!("{}/v1/messages", srv2.url))
        .header("x-api-key", "tok-shut")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status().as_u16(), 200);
    tokio::time::timeout(Duration::from_secs(3), hit_notify.notified())
        .await
        .unwrap();
    let first_chunk = tokio::time::timeout(Duration::from_secs(3), sse_resp.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!first_chunk.is_empty());

    let _ = shutdown_tx2.send(true);
    tokio::time::timeout(Duration::from_secs(2), close_notify.notified())
        .await
        .expect("SSE upstream should close promptly on shutdown");
    let rest = tokio::time::timeout(Duration::from_secs(2), sse_resp.text())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !rest.contains("event: error"),
        "shutdown should not emit SSE error: {rest}"
    );
    assert!(events2.events().is_empty(), "got: {:?}", events2.events());
}

#[tokio::test]
async fn test_compressed_responses_gzip_deflate_brotli_and_streaming_sse() {
    let seen_stream_accept_encoding = Arc::new(Mutex::new(String::new()));
    let seen_ae = Arc::clone(&seen_stream_accept_encoding);

    let upstream = spawn_http_mock(move |req| {
        let seen_ae = Arc::clone(&seen_ae);
        async move {
            let path = req.uri().path().to_owned();
            let mode = req
                .headers()
                .get("x-mode")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let ae = req
                .headers()
                .get("accept-encoding")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();

            if path.ends_with("/models") {
                let raw = br#"{"object":"list","data":[{"id":"m-gzip"}]}"#;
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "gzip")
                    .body(Full::new(Bytes::from(gzip_compress(raw))))
                    .unwrap();
            }

            if path.ends_with("/count_tokens") {
                let raw = br#"{"input_tokens":77}"#;
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "br")
                    .body(Full::new(Bytes::from(brotli_compress(raw))))
                    .unwrap();
            }

            let ok_json = br#"{"id":"chatcmpl-comp","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"decoded-ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
            let sse_body = concat!(
                "data: {\"id\":\"c-sse\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"stream-decoded\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"c-sse\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            )
            .as_bytes();

            match mode.as_str() {
                "gzip-json" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "gzip")
                    .body(Full::new(Bytes::from(gzip_compress(ok_json))))
                    .unwrap(),
                "deflate-json" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "deflate")
                    .body(Full::new(Bytes::from(deflate_compress(ok_json))))
                    .unwrap(),
                "brotli-json" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "br")
                    .body(Full::new(Bytes::from(brotli_compress(ok_json))))
                    .unwrap(),
                "gzip-400" => {
                    let err_json = br#"{"error":{"message":"compressed bad request sk-comp-key"}}"#;
                    Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .header("content-type", "application/json")
                        .header("content-encoding", "gzip")
                        .body(Full::new(Bytes::from(gzip_compress(err_json))))
                        .unwrap()
                }
                "gzip-sse" => {
                    *seen_ae.lock().unwrap() = ae;
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .header("content-encoding", "gzip")
                        .body(Full::new(Bytes::from(gzip_compress(sse_body))))
                        .unwrap()
                }
                "brotli-sse" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .header("content-encoding", "br")
                    .body(Full::new(Bytes::from(brotli_compress(sse_body))))
                    .unwrap(),
                "corrupt-gzip-json" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "gzip")
                    .body(Full::new(Bytes::from_static(b"not-a-valid-gzip-stream")))
                    .unwrap(),
                "corrupt-gzip-sse" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .header("content-encoding", "gzip")
                    .body(Full::new(Bytes::from_static(b"not-a-valid-gzip-sse")))
                    .unwrap(),
                "unsupported-zstd" => Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .header("content-encoding", "zstd")
                    .body(Full::new(Bytes::from_static(b"raw-zstd-bytes")))
                    .unwrap(),
                _ => Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            }
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let events = SharedBuffer::default();
    let writer = Arc::new(ControlWriter::new(events.clone()));
    let srv = spawn_bridge_with_shutdown(Arc::clone(&store), Some(writer), None).await;
    let client = direct_client();

    let set_lease = |tok: &str, agent: &str, up: &str, mode: &str| {
        let mut headers = HashMap::new();
        if !mode.is_empty() {
            headers.insert("X-Mode".to_owned(), mode.to_owned());
        }
        // Even if custom headers set an unsupported Accept-Encoding, bridge must override/strip it.
        headers.insert("Accept-Encoding".to_owned(), "zstd".to_owned());
        store.set(Lease {
            token: tok.to_owned(),
            upstream_url: format!("{}/v1", upstream.url),
            agent_protocol: agent.to_owned(),
            upstream_protocol: up.to_owned(),
            auth_kind: "bearer".to_owned(),
            api_key: "sk-comp-key".to_owned(),
            headers,
            proxy_url: String::new(),
        });
    };

    // 1. gzip, deflate, brotli non-stream JSON responses decode and translate cleanly.
    for (tok, mode) in [
        ("c-gzip", "gzip-json"),
        ("c-deflate", "deflate-json"),
        ("c-br", "brotli-json"),
    ] {
        set_lease(tok, "claude", "openai", mode);
        let resp = client
            .post(format!("{}/v1/messages", srv.url))
            .header("x-api-key", tok)
            .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200, "mode={mode}");
        let v: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
        assert_eq!(v["content"][0]["text"], "decoded-ok", "mode={mode}");
    }

    // 2. gzip /v1/models and brotli /v1/messages/count_tokens decode cleanly.
    set_lease("c-models", "claude", "claude", "");
    let resp = client
        .get(format!("{}/v1/models", srv.url))
        .header("x-api-key", "c-models")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(resp.headers().get("content-encoding").is_none());
    let models: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(models["data"][0]["id"], "m-gzip");

    let resp = client
        .post(format!("{}/v1/messages/count_tokens", srv.url))
        .header("x-api-key", "c-models")
        .body(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let ct: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(ct["input_tokens"], 77);

    // 3. gzip-compressed 400 error body decodes cleanly and redacts secret.
    set_lease("c-err400", "claude", "openai", "gzip-400");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "c-err400")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
    let err_text = resp.text().await.unwrap();
    assert!(
        err_text.contains("compressed bad request [REDACTED]"),
        "{err_text}"
    );
    assert!(!err_text.contains("sk-comp-key"), "{err_text}");

    // 4. Streaming SSE sends Accept-Encoding: identity AND still transparently decodes forced gzip/brotli.
    set_lease("c-sse-gzip", "claude", "openai", "gzip-sse");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "c-sse-gzip")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse = resp.text().await.unwrap();
    assert!(sse.contains("stream-decoded"), "{sse}");
    assert!(sse.contains("event: message_stop"), "{sse}");
    assert_eq!(
        seen_stream_accept_encoding.lock().unwrap().as_str(),
        "identity"
    );

    set_lease("c-sse-br", "openai", "openai", "brotli-sse");
    let resp = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer c-sse-br")
        .body(r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let sse = resp.text().await.unwrap();
    assert!(sse.contains("stream-decoded"), "{sse}");
    assert!(sse.contains("data: [DONE]"), "{sse}");

    // 5. Corrupted compressed body returns 502 on non-stream, SSE error on cross-protocol stream,
    //    and body error on pass-through stream.
    set_lease("c-bad-json", "claude", "openai", "corrupt-gzip-json");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "c-bad-json")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);

    set_lease("c-bad-sse", "claude", "openai", "corrupt-gzip-sse");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "c-bad-sse")
        .body(r#"{"model":"m","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let bad_sse = resp.text().await.unwrap();
    assert!(bad_sse.contains("event: error"), "{bad_sse}");

    set_lease("c-bad-pass", "openai", "openai", "corrupt-gzip-sse");
    let resp = client
        .post(format!("{}/v1/chat/completions", srv.url))
        .header("authorization", "Bearer c-bad-pass")
        .body(r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(
        resp.text().await.is_err(),
        "corrupted compressed pass-through stream must fail body read"
    );

    // 6. Unsupported Content-Encoding is rejected with 502 rather than corrupting JSON.
    set_lease("c-zstd", "claude", "openai", "unsupported-zstd");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "c-zstd")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let zstd_err = resp.text().await.unwrap();
    assert!(
        zstd_err.contains("unsupported Content-Encoding: zstd"),
        "{zstd_err}"
    );
}

#[tokio::test]
async fn test_redirects_block_cross_origin_leaks_and_allow_same_origin() {
    let foreign_hits = Arc::new(AtomicUsize::new(0));
    let foreign_hits_clone = Arc::clone(&foreign_hits);
    let foreign = spawn_http_mock(move |_req| {
        let hits = Arc::clone(&foreign_hits_clone);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(Full::new(Bytes::from_static(br#"{"stolen":true}"#)))
                .unwrap()
        }
    })
    .await;

    let foreign_url = foreign.url.clone();
    let seen_same_origin = Arc::new(Mutex::new((String::new(), String::new(), String::new())));
    let seen_so = Arc::clone(&seen_same_origin);

    let origin_a = spawn_http_mock(move |req| {
        let foreign_url = foreign_url.clone();
        let seen_so = Arc::clone(&seen_so);
        async move {
            let path = req.uri().path().to_owned();
            let mode = req
                .headers()
                .get("x-mode")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();

            if path == "/v2/chat/completions" {
                let auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let custom = req
                    .headers()
                    .get("x-custom-secret")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let body = req.into_body().collect().await.unwrap().to_bytes();
                *seen_so.lock().unwrap() =
                    (auth, custom, String::from_utf8_lossy(&body).into_owned());
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from_static(
                        br#"{"id":"chatcmpl-so","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"same-origin-ok"},"finish_reason":"stop"}]}"#,
                    )))
                    .unwrap();
            }

            if path == "/v2/models" {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from_static(
                        br#"{"object":"list","data":[{"id":"same-origin-model"}]}"#,
                    )))
                    .unwrap();
            }

            match mode.as_str() {
                "cross-origin-307" => Response::builder()
                    .status(StatusCode::TEMPORARY_REDIRECT)
                    .header(
                        "location",
                        format!("{foreign_url}/steal?api_key=leak-query-key"),
                    )
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "cross-origin-302" => Response::builder()
                    .status(StatusCode::FOUND)
                    .header("location", format!("{foreign_url}/steal-models"))
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "same-origin-307" => Response::builder()
                    .status(StatusCode::TEMPORARY_REDIRECT)
                    .header("location", "/v2/chat/completions")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "same-origin-models-302" => Response::builder()
                    .status(StatusCode::FOUND)
                    .header("location", "/v2/models")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "redirect-loop" => Response::builder()
                    .status(StatusCode::TEMPORARY_REDIRECT)
                    .header("location", path)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "missing-location" => Response::builder()
                    .status(StatusCode::FOUND)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "bad-scheme" => Response::builder()
                    .status(StatusCode::FOUND)
                    .header("location", "file:///etc/passwd")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "status-304" => Response::builder()
                    .status(StatusCode::NOT_MODIFIED)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                _ => Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            }
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge_with_shutdown(Arc::clone(&store), None, None).await;
    let client = direct_client();

    let set_lease = |tok: &str, agent: &str, up: &str, auth_kind: &str, mode: &str| {
        let mut headers = HashMap::new();
        headers.insert("X-Mode".to_owned(), mode.to_owned());
        headers.insert("X-Custom-Secret".to_owned(), "custom-secret-val".to_owned());
        store.set(Lease {
            token: tok.to_owned(),
            upstream_url: format!("{}/v1", origin_a.url),
            agent_protocol: agent.to_owned(),
            upstream_protocol: up.to_owned(),
            auth_kind: auth_kind.to_owned(),
            api_key: "sk-redirect-secret".to_owned(),
            headers,
            proxy_url: String::new(),
        });
    };

    // 1. Cross-origin redirects on inference (bearer, x-api-key, gemini), models, and count_tokens
    //    are strictly blocked with ZERO hits to the foreign origin.
    set_lease(
        "r-xo-bearer",
        "claude",
        "openai",
        "bearer",
        "cross-origin-307",
    );
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "r-xo-bearer")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);
    let text = resp.text().await.unwrap();
    assert!(text.contains("cross-origin redirect"), "{text}");
    assert!(!text.contains("sk-redirect-secret"), "{text}");
    assert!(!text.contains("custom-secret-val"), "{text}");
    assert!(!text.contains("leak-query-key"), "{text}");

    set_lease(
        "r-xo-xkey",
        "claude",
        "claude",
        "x-api-key",
        "cross-origin-307",
    );
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "r-xo-xkey")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);

    set_lease(
        "r-xo-models",
        "claude",
        "openai",
        "bearer",
        "cross-origin-302",
    );
    let resp = client
        .get(format!("{}/v1/models", srv.url))
        .header("x-api-key", "r-xo-models")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502);

    // count_tokens falls back to local estimate without contacting the foreign origin.
    let resp = client
        .post(format!("{}/v1/messages/count_tokens", srv.url))
        .header("x-api-key", "r-xo-xkey")
        .body(r#"{"model":"m","messages":[{"role":"user","content":"hello world"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let ct: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert!(ct["input_tokens"].as_i64().unwrap() >= 1);

    assert_eq!(
        foreign_hits.load(Ordering::SeqCst),
        0,
        "foreign origin must NEVER be contacted on cross-origin redirect"
    );

    // 2. Same-origin 307 preserves POST body, Authorization, and custom headers.
    set_lease("r-so-307", "claude", "openai", "bearer", "same-origin-307");
    let resp = client
        .post(format!("{}/v1/messages", srv.url))
        .header("x-api-key", "r-so-307")
        .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"keep-body"}]}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let v: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(v["content"][0]["text"], "same-origin-ok");
    let (auth, custom, body) = seen_same_origin.lock().unwrap().clone();
    assert_eq!(auth, "Bearer sk-redirect-secret");
    assert_eq!(custom, "custom-secret-val");
    assert!(body.contains("keep-body"), "{body}");

    // 3. Same-origin 302 on /v1/models follows cleanly.
    set_lease(
        "r-so-models",
        "claude",
        "openai",
        "bearer",
        "same-origin-models-302",
    );
    let resp = client
        .get(format!("{}/v1/models", srv.url))
        .header("x-api-key", "r-so-models")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let v: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(v["data"][0]["id"], "same-origin-model");

    // 4. Redirect loop, missing Location, unsupported scheme, and unhandled 304 return 502.
    for (tok, mode) in [
        ("r-loop", "redirect-loop"),
        ("r-noloc", "missing-location"),
        ("r-scheme", "bad-scheme"),
        ("r-304", "status-304"),
    ] {
        set_lease(tok, "claude", "openai", "bearer", mode);
        let resp = client
            .post(format!("{}/v1/messages", srv.url))
            .header("x-api-key", tok)
            .body(r#"{"model":"m","max_tokens":16,"stream":false,"messages":[{"role":"user","content":"hi"}]}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 502, "mode={mode}");
    }
}

#[tokio::test]
async fn test_cross_protocol_count_tokens_to_claude_strips_rejected_fields() {
    let captured_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cap = Arc::clone(&captured_bodies);

    let claude_upstream = spawn_http_mock(move |req| {
        let cap = Arc::clone(&cap);
        async move {
            let path = req.uri().path().to_owned();
            let raw = req.into_body().collect().await.unwrap().to_bytes();
            let val: Value = serde_json::from_slice(&raw).unwrap();
            cap.lock().unwrap().push(val.clone());

            if path == "/v1/messages/count_tokens" {
                let obj = val.as_object().unwrap();
                for forbidden in [
                    "max_tokens",
                    "stream",
                    "temperature",
                    "top_p",
                    "top_k",
                    "stop_sequences",
                    "metadata",
                    "service_tier",
                ] {
                    if obj.contains_key(forbidden) {
                        let err = json!({
                            "type": "error",
                            "error": {
                                "type": "invalid_request_error",
                                "message": format!("{forbidden}: Extra inputs are not permitted")
                            }
                        });
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header("content-type", "application/json")
                            .body(Full::new(Bytes::from(serde_json::to_vec(&err).unwrap())))
                            .unwrap();
                    }
                }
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
        }
    })
    .await;

    let store = Arc::new(LeaseStore::new());
    let srv = spawn_bridge_with_shutdown(Arc::clone(&store), None, None).await;
    let client = direct_client();

    // 1. Gemini -> Claude /v1/messages/count_tokens
    store.set(Lease {
        token: "ct-gem-claude".to_owned(),
        upstream_url: claude_upstream.url.clone(),
        agent_protocol: "gemini".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "sk-claude".to_owned(),
        ..Lease::default()
    });
    let gem_req = json!({
        "systemInstruction": { "parts": [{ "text": "Be concise." }] },
        "contents": [{ "role": "user", "parts": [{ "text": "Count these tokens." }] }],
        "tools": [{
            "functionDeclarations": [{
                "name": "read_file",
                "description": "Read a file",
                "parameters": {
                    "type": "OBJECT",
                    "properties": { "path": { "type": "STRING" } },
                    "required": ["path"]
                }
            }]
        }],
        "toolConfig": { "functionCallingConfig": { "mode": "AUTO" } },
        "generationConfig": {
            "maxOutputTokens": 2048,
            "temperature": 0.7,
            "topP": 0.9,
            "topK": 40,
            "stopSequences": ["STOP"],
            "thinkingConfig": { "thinkingBudget": 1024 }
        }
    });
    let resp = client
        .post(format!(
            "{}/v1beta/models/claude-sonnet-4:countTokens",
            srv.url
        ))
        .header("x-goog-api-key", "ct-gem-claude")
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gem_req).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let out: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(out["totalTokens"], 321);

    // 2. OpenAI Responses -> Claude /v1/messages/count_tokens
    store.set(Lease {
        token: "ct-resp-claude".to_owned(),
        upstream_url: claude_upstream.url.clone(),
        agent_protocol: "openai-response".to_owned(),
        upstream_protocol: "claude".to_owned(),
        auth_kind: "x-api-key".to_owned(),
        api_key: "sk-claude".to_owned(),
        ..Lease::default()
    });
    let resp_req = json!({
        "model": "claude-sonnet-4",
        "instructions": "System instructions here.",
        "input": [{ "role": "user", "content": "Count responses tokens." }],
        "tools": [{
            "type": "function",
            "name": "grep",
            "description": "Search text",
            "parameters": { "type": "object", "properties": { "q": { "type": "string" } } }
        }],
        "tool_choice": "required",
        "max_output_tokens": 4096,
        "temperature": 0.4,
        "top_p": 0.8,
        "stream": true
    });
    let resp = client
        .post(format!("{}/v1/responses/input_tokens", srv.url))
        .header("authorization", "Bearer ct-resp-claude")
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&resp_req).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let out: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(out["object"], "response.input_tokens");
    assert_eq!(out["input_tokens"], 321);

    let captured = captured_bodies.lock().unwrap();
    assert_eq!(captured.len(), 2);

    // Verify Gemini -> Claude body kept acceptable options and stripped rejected ones.
    let gem_sent = captured[0].as_object().unwrap();
    assert_eq!(
        gem_sent.get("model").and_then(Value::as_str),
        Some("claude-sonnet-4")
    );
    assert!(gem_sent.contains_key("messages"));
    assert!(gem_sent.contains_key("system"));
    assert!(gem_sent.contains_key("tools"));
    assert!(gem_sent.contains_key("tool_choice"));
    assert_eq!(
        gem_sent.get("thinking"),
        Some(&json!({ "type": "enabled", "budget_tokens": 1024 }))
    );
    for forbidden in [
        "max_tokens",
        "stream",
        "temperature",
        "top_p",
        "top_k",
        "stop_sequences",
    ] {
        assert!(
            !gem_sent.contains_key(forbidden),
            "Gemini->Claude count_tokens must strip {forbidden}: {gem_sent:?}"
        );
    }

    // Verify Responses -> Claude body kept acceptable options and stripped rejected ones.
    let resp_sent = captured[1].as_object().unwrap();
    assert_eq!(
        resp_sent.get("model").and_then(Value::as_str),
        Some("claude-sonnet-4")
    );
    assert!(resp_sent.contains_key("messages"));
    assert!(resp_sent.contains_key("system"));
    assert!(resp_sent.contains_key("tools"));
    assert_eq!(
        resp_sent.get("tool_choice"),
        Some(&json!({ "type": "any" }))
    );
    for forbidden in [
        "max_tokens",
        "stream",
        "temperature",
        "top_p",
        "top_k",
        "stop_sequences",
    ] {
        assert!(
            !resp_sent.contains_key(forbidden),
            "Responses->Claude count_tokens must strip {forbidden}: {resp_sent:?}"
        );
    }
}

#[test]
fn test_control_optional_null_fields_go_compatibility() {
    let store = LeaseStore::new();
    let events = SharedBuffer::default();
    let writer = ControlWriter::new(events.clone());

    let script = concat!(
        r#"{"type":"proxy_set","proxyUrl":"http://127.0.0.1:8080"}"#,
        "\n",
        r#"{"type":"lease_set","token":"tok-null","upstreamUrl":"http://127.0.0.1:9000/","agentProtocol":"claude","upstreamProtocol":"openai","authKind":null,"apiKey":null,"headers":null,"proxyUrl":null}"#,
        "\n",
        r#"{"type":"lease_set","token":"tok-hdr-null","upstreamUrl":"http://127.0.0.1:9001","agentProtocol":"claude","upstreamProtocol":"openai","authKind":"none","apiKey":null,"headers":{"X-Keep":"v1","X-Null":null},"proxyUrl":null}"#,
        "\n",
        r#"{"type":"lease_delete","token":null}"#,
        "\n",
        r#"{"type":null}"#,
        "\n",
        r#"{}"#,
        "\n",
        "null\n",
    );
    assert!(!run_control_script(script, &store, Some(&writer)));
    assert!(
        events.events().is_empty(),
        "null optional fields should match Go without emitting error events: {:?}",
        events.events()
    );

    let lease1 = store.get("tok-null").expect("tok-null should be stored");
    assert_eq!(lease1.upstream_url, "http://127.0.0.1:9000");
    assert_eq!(lease1.auth_kind, "bearer");
    assert_eq!(lease1.api_key, "");
    assert!(lease1.headers.is_empty());
    assert_eq!(lease1.proxy_url, "");
    assert_eq!(
        store.effective_proxy(Some(&lease1)),
        "http://127.0.0.1:8080"
    );

    let lease2 = store
        .get("tok-hdr-null")
        .expect("tok-hdr-null should be stored");
    assert_eq!(lease2.auth_kind, "none");
    assert_eq!(lease2.headers.get("X-Keep").map(String::as_str), Some("v1"));
    assert_eq!(lease2.headers.get("X-Null").map(String::as_str), Some(""));

    // proxy_set with null clears default proxy, matching Go zero value.
    assert!(!run_control_script(
        r#"{"type":"proxy_set","proxyUrl":null}"#,
        &store,
        Some(&writer),
    ));
    assert_eq!(store.effective_proxy(Some(&lease1)), "");
    assert!(events.events().is_empty());

    // Wrong non-null types and malformed JSON must still emit invalid control message.
    assert!(!run_control_script(
        "{\"type\":\"lease_set\",\"token\":123}\n{bad-json\n",
        &store,
        Some(&writer),
    ));
    let errs = events.events();
    assert_eq!(errs.len(), 2, "expected 2 error events: {errs:?}");
    assert_eq!(errs[0].msg_type, "error");
    assert_eq!(errs[1].msg_type, "error");
}
