use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};

use super::super::{DriverResult, Event, Input, Outcome, Turn};
use super::http::{OpenCodeHttp, SharedEventInbox};
use super::permissions::{
    OPTION_ALLOW, OPTION_ALWAYS, OPTION_OTHER, OPTION_REJECT, unsafe_saved_pattern,
};
use super::preflight::{
    ATTACH_BYTES, build_prompt_payload, file_uri_from_path, is_valid_session_id, location_query,
    parse_command, supports_for_platform, validate_turn_for_platform, validate_turn_preflight,
    version_supported,
};
use super::process::{ServerProcess, StartupOutcome, listening_url, validate_loopback_base_url};
use super::{ControlGuard, DriverConfig, drive_connected, supports};

const TEST_PASSWORD: &str = "test-loopback-secret-token";

fn base_turn(cwd: PathBuf) -> Turn {
    Turn {
        agent: "opencode".to_owned(),
        program: PathBuf::from("/usr/local/bin/opencode"),
        args: vec!["serve".to_owned()],
        cwd,
        resume: None,
        model: None,
        mode: None,
        effort: None,
        text: "Say hello".to_owned(),
        images: Vec::new(),
        files: Vec::new(),
        environment: Default::default(),
        provider: None,
        mcp_servers: Vec::new(),
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    auth: Option<String>,
    body: Option<Value>,
}

enum SseCmd {
    Event(Value),
    Raw(String),
    Close,
}

struct HttpReply {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpReply {
    fn json(status: u16, val: Value) -> Self {
        let reason = match status {
            200 => "OK",
            204 => "No Content",
            400 => "Bad Request",
            401 => "Unauthorized",
            404 => "Not Found",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "Error",
        };
        Self {
            status,
            reason,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: val.to_string(),
        }
    }

    fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            reason: "Found",
            headers: vec![("Location".to_owned(), location.to_owned())],
            body: String::new(),
        }
    }
}

type MockHandler =
    Arc<dyn Fn(&RecordedRequest, &mpsc::Sender<SseCmd>) -> HttpReply + Send + Sync + 'static>;

struct MockServer {
    addr: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    sse_tx: mpsc::Sender<SseCmd>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(send_connected: bool, handler: MockHandler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback mock");
        let port = listener.local_addr().expect("local addr").port();
        let addr = format!("http://127.0.0.1:{port}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (sse_tx, sse_rx) = mpsc::channel::<SseCmd>();
        let sse_rx = Arc::new(Mutex::new(Some(sse_rx)));
        let stop = Arc::new(AtomicBool::new(false));

        let req_log = Arc::clone(&requests);
        let stop_flag = Arc::clone(&stop);
        let tx_clone = sse_tx.clone();
        let handle = thread::spawn(move || {
            let mut workers: Vec<JoinHandle<()>> = Vec::new();
            for stream in listener.incoming() {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else {
                    break;
                };
                let log = Arc::clone(&req_log);
                let h = Arc::clone(&handler);
                let tx = tx_clone.clone();
                let rx_slot = Arc::clone(&sse_rx);
                workers.push(thread::spawn(move || {
                    handle_conn(stream, log, h, tx, rx_slot, send_connected);
                }));
            }
            for w in workers {
                let _ = w.join();
            }
        });

        Self {
            addr,
            requests,
            sse_tx,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self) -> &str {
        &self.addr
    }

    fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests").clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.sse_tx.send(SseCmd::Close);
        if let Some(port) = self.addr.strip_prefix("http://127.0.0.1:") {
            let _ = TcpStream::connect(format!("127.0.0.1:{port}"));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    handler: MockHandler,
    sse_tx: mpsc::Sender<SseCmd>,
    sse_rx_slot: Arc<Mutex<Option<mpsc::Receiver<SseCmd>>>>,
    send_connected: bool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Some(req) = read_http_request(&mut stream) else {
        return;
    };
    log.lock().expect("log").push(req.clone());

    if req.method == "GET" && req.path == "/api/event" {
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        if stream.write_all(header.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        if send_connected {
            let connected = "data: {\"type\":\"server.connected\",\"data\":{}}\n\n";
            if stream.write_all(connected.as_bytes()).is_err() || stream.flush().is_err() {
                return;
            }
        }
        let rx = sse_rx_slot.lock().expect("sse rx").take();
        if let Some(rx) = rx {
            while let Ok(cmd) = rx.recv() {
                let chunk = match cmd {
                    SseCmd::Event(val) => format!("data: {val}\n\n"),
                    SseCmd::Raw(raw) => raw,
                    SseCmd::Close => break,
                };
                if stream.write_all(chunk.as_bytes()).is_err() || stream.flush().is_err() {
                    break;
                }
            }
        }
        return;
    }

    let reply = handler(&req, &sse_tx);
    let mut raw = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.reason,
        reply.body.len()
    );
    for (k, v) in reply.headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    raw.push_str("\r\n");
    raw.push_str(&reply.body);
    let _ = stream.write_all(raw.as_bytes());
    let _ = stream.flush();
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut parts = request_line.trim_end().split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();

    let mut content_len: usize = 0;
    let mut auth = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("authorization") {
                auth = Some(v.trim().to_owned());
            }
        }
    }

    let body = if content_len > 0 {
        let mut buf = vec![0u8; content_len];
        reader.read_exact(&mut buf).ok()?;
        serde_json::from_slice(&buf).ok()
    } else {
        None
    };

    Some(RecordedRequest {
        method,
        path,
        auth,
        body,
    })
}

fn run_against_mock(
    server: &MockServer,
    turn: &Turn,
    controls: mpsc::Receiver<Input>,
    config: DriverConfig,
) -> (DriverResult<Outcome>, Vec<Event>) {
    let validated = validate_turn_preflight(turn).expect("preflight");
    let prompt = build_prompt_payload(turn).expect("prompt");
    let http = OpenCodeHttp::new(server.url(), TEST_PASSWORD).expect("http");
    let inbox = Arc::new(SharedEventInbox::new());
    let mut ctrl_guard = ControlGuard::start(controls, Arc::clone(&inbox)).expect("controls");
    let mut collected = Vec::new();
    let mut on_event = |ev: Event| -> DriverResult<()> {
        collected.push(ev);
        Ok(())
    };
    let (outcome, sse_handle) = drive_connected(
        &http,
        &validated,
        &prompt,
        &inbox,
        &mut on_event,
        &config,
        None,
    );
    let _ = server.sse_tx.send(SseCmd::Close);
    inbox.begin_shutdown();
    if let Some(handle) = sse_handle {
        let _ = handle.join();
    }
    ctrl_guard.stop();
    (outcome, collected)
}

fn fast_config() -> DriverConfig {
    DriverConfig {
        stream_connect_timeout: Duration::from_secs(3),
        quiet_stream_timeout: Duration::from_secs(3),
        cancel_drain_timeout: Duration::from_secs(2),
        exit_drain_timeout: Duration::from_millis(80),
        offer_retries: 2,
        offer_retry_delay: Duration::from_millis(5),
        max_sse_event_bytes: 1024 * 1024,
    }
}

fn expected_auth() -> String {
    format!(
        "Basic {}",
        BASE64_STANDARD.encode(format!("opencode:{TEST_PASSWORD}"))
    )
}

// ---------------------------------------------------------------------------
// 1. Preflight, version, URL, and saved-pattern safety tests
// ---------------------------------------------------------------------------

#[test]
fn preflight_supports_and_preserves_acp_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut turn = base_turn(dir.path().to_path_buf());

    // Bare `[]`, `["serve"]`, full loopback serve flags, and safe prefix before `serve` are accepted.
    assert!(supports(&turn));
    turn.args = Vec::new();
    assert!(supports(&turn));
    turn.args = vec![
        "serve".to_owned(),
        "--stdio".to_owned(),
        "--hostname".to_owned(),
        "127.0.0.1".to_owned(),
        "--port".to_owned(),
        "0".to_owned(),
    ];
    assert!(supports(&turn));
    turn.args = vec![
        "--log-level".to_owned(),
        "warn".to_owned(),
        "serve".to_owned(),
    ];
    let validated = validate_turn_preflight(&turn).expect("prefix serve valid");
    assert_eq!(
        validated.spawn_args,
        vec![
            "--log-level",
            "warn",
            "serve",
            "--stdio",
            "--hostname",
            "127.0.0.1",
            "--port",
            "0"
        ]
    );

    // Explicit ACP fallback MUST return false so `acp::supports` can handle it.
    turn.args = vec!["acp".to_owned()];
    assert!(!supports(&turn));

    // Non-loopback hostname, fixed port, bypass flags, and unknown subcommands are rejected.
    for bad_args in [
        vec![
            "serve".to_owned(),
            "--hostname".to_owned(),
            "0.0.0.0".to_owned(),
        ],
        vec!["serve".to_owned(), "--hostname=localhost".to_owned()],
        vec!["serve".to_owned(), "--port".to_owned(), "4096".to_owned()],
        vec!["serve".to_owned(), "--yolo".to_owned()],
        vec!["run".to_owned()],
    ] {
        turn.args = bad_args;
        assert!(!supports(&turn));
    }

    // Non-OpenCode and multi-agent slugs are rejected.
    turn.args = vec!["serve".to_owned()];
    turn.agent = "codex".to_owned();
    assert!(!supports(&turn));
    turn.agent = "opencode~alt".to_owned();
    assert!(!supports(&turn));
    turn.agent = "opencode".to_owned();

    // Reject a forged managed model without a matching provider.
    turn.model = Some("kettu_custom/my-model".to_owned());
    assert!(!supports(&turn));
    assert_eq!(
        validate_turn_preflight(&turn).unwrap_err(),
        "provider_selection_required"
    );
    turn.model = Some("deepseek/deepseek-flash".to_owned());
    assert!(supports(&turn));

    // Reject Windows batch shims before invoking cmd.exe.
    let mut win_turn = base_turn(PathBuf::from(r"C:\work\app"));
    win_turn.program = PathBuf::from(r"C:\tools\opencode.cmd");
    assert!(!supports_for_platform(&win_turn, true));
    assert_eq!(
        validate_turn_for_platform(&win_turn, true).unwrap_err(),
        "unsafe_executable"
    );

    // SSE MCP transport is rejected; http and stdio are normalized.
    turn.mcp_servers = vec![json!({
        "type": "sse",
        "name": "legacy",
        "url": "http://127.0.0.1:9000/sse"
    })];
    assert!(!supports(&turn));
    turn.mcp_servers = vec![
        json!({
            "type": "http",
            "name": "docs",
            "url": "https://docs.example/mcp",
            "headers": [{ "name": "X-Test", "value": "1" }]
        }),
        json!({
            "type": "stdio",
            "name": "local-tool",
            "command": "/usr/bin/tool",
            "args": ["--flag"],
            "env": { "MODE": "safe" }
        }),
    ];
    let normalized = validate_turn_preflight(&turn).expect("valid mcp");
    assert_eq!(normalized.mcp_servers.len(), 2);
    assert_eq!(normalized.mcp_servers[0].config["type"], "remote");
    assert_eq!(normalized.mcp_servers[0].config["oauth"], false);
    assert_eq!(normalized.mcp_servers[1].config["type"], "local");
    assert_eq!(
        normalized.mcp_servers[1].config["command"],
        json!(["/usr/bin/tool", "--flag"])
    );
}

#[test]
fn version_range_url_and_helpers_match_ts_adapter() {
    assert!(version_supported("2.3.2"));
    assert!(version_supported("2.4.0"));
    assert!(version_supported("2.9.1-rc.1"));
    assert!(!version_supported("2.3.1"));
    assert!(!version_supported("2.0.32"));
    assert!(!version_supported("1.9.9"));
    assert!(!version_supported("3.0.0"));
    assert!(!version_supported(""));
    assert!(!version_supported("not-a-version"));

    assert!(validate_loopback_base_url("http://127.0.0.1:43210").is_some());
    assert!(validate_loopback_base_url("http://127.0.0.1:0").is_none());
    assert!(validate_loopback_base_url("http://0.0.0.0:43210").is_none());
    assert!(validate_loopback_base_url("http://localhost:43210").is_none());
    assert!(validate_loopback_base_url("https://127.0.0.1:43210").is_none());
    assert!(validate_loopback_base_url("http://127.0.0.1:43210/api").is_none());
    assert!(validate_loopback_base_url("http://user:pw@127.0.0.1:43210").is_none());

    assert_eq!(
        listening_url(r#"{"url":"http://127.0.0.1:51234"}"#).as_deref(),
        Some("http://127.0.0.1:51234")
    );
    assert!(listening_url(r#"{"url":"http://example.com:80"}"#).is_none());

    assert!(is_valid_session_id("ses_abc123XYZ"));
    assert!(!is_valid_session_id("ses_"));
    assert!(!is_valid_session_id("bad_123"));
    assert!(!is_valid_session_id("ses_abc/../../x"));

    assert_eq!(
        parse_command("/review src/main.rs"),
        Some(("review".to_owned(), "src/main.rs".to_owned()))
    );
    assert_eq!(parse_command("hello /world"), None);
    assert_eq!(
        location_query("/work/my app"),
        "location%5Bdirectory%5D=%2Fwork%2Fmy%20app"
    );
    assert_eq!(
        file_uri_from_path(&PathBuf::from("/work/my file.txt")).unwrap(),
        "file:///work/my%20file.txt"
    );
}

#[test]
fn saved_pattern_safety_matches_ts_rules() {
    assert!(!unsafe_saved_pattern("shell", "echo *"));
    assert!(!unsafe_saved_pattern("shell", "git status *"));
    assert!(!unsafe_saved_pattern("edit", "/work/app/*"));

    assert!(unsafe_saved_pattern("shell", "rm *"));
    assert!(unsafe_saved_pattern("shell", "bash *"));
    assert!(unsafe_saved_pattern("shell", "git diff *"));
    assert!(unsafe_saved_pattern("shell", "echo *foo*"));
    assert!(unsafe_saved_pattern("shell", "echo hi && rm -rf /"));
    assert!(unsafe_saved_pattern("bash", "curl *"));
}

// ---------------------------------------------------------------------------
// 2. Version validation, redirects, and preflight validation
// ---------------------------------------------------------------------------

#[test]
fn unsupported_version_is_rejected_before_session_effects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());

    for bad_version in ["2.3.1", "2.0.32", "3.0.0"] {
        let ver = bad_version.to_owned();
        let server = MockServer::start(
            true,
            Arc::new(move |req, _| {
                if req.method == "GET" && req.path == "/api/info" {
                    return HttpReply::json(200, json!({ "version": ver }));
                }
                HttpReply::json(500, json!({ "message": "unexpected" }))
            }),
        );
        let (_tx, rx) = mpsc::channel();
        let (outcome, events) = run_against_mock(&server, &turn, rx, fast_config());
        assert_eq!(outcome, Err("unsupported_version"), "version {bad_version}");
        assert!(events.is_empty());
        let recorded = server.recorded();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].path, "/api/info");
        assert_eq!(recorded[0].auth.as_deref(), Some(expected_auth().as_str()));
    }
}

#[test]
fn rejects_redirect_without_following_to_other_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());

    let server = MockServer::start(
        true,
        Arc::new(|req, _| {
            if req.method == "GET" && req.path == "/api/info" {
                return HttpReply::redirect("http://192.0.2.1/evil");
            }
            HttpReply::json(500, json!({}))
        }),
    );
    let (_tx, rx) = mpsc::channel();
    let (outcome, _) = run_against_mock(&server, &turn, rx, fast_config());
    assert_eq!(outcome, Err("redirect_rejected"));
}

#[test]
fn reports_failure_after_session_side_effects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_after1" } }))
            }
            ("POST", "/api/session/ses_after1/prompt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.started",
                    "data": { "sessionID": "ses_after1" }
                })));
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.failed",
                    "data": {
                        "sessionID": "ses_after1",
                        "error": { "type": "provider.no-route", "message": "Model unavailable" }
                    }
                })));
                HttpReply::json(200, json!({ "data": { "id": "msg_1" } }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let (_tx, rx) = mpsc::channel();
    let (outcome, events) = run_against_mock(&server, &turn, rx, fast_config());
    assert_eq!(outcome, Err("turn_failed"));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Session(id) if id == "ses_after1"))
    );
}

// ---------------------------------------------------------------------------
// 3. Full streaming turn, attachments, tools, reasoning, usage
// ---------------------------------------------------------------------------

#[test]
fn streams_incremental_turn_with_tools_usage_and_attachments() {
    let dir = tempfile::tempdir().expect("tempdir");
    let small_file = dir.path().join("note.txt");
    std::fs::write(&small_file, "hello from kettu\n").expect("write note");

    let img_file = dir.path().join("pixel.png");
    let png_header: [u8; 16] = [
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R',
    ];
    std::fs::write(&img_file, png_header).expect("write png");

    // Oversized linked file falls back to `@<path>` in prompt text.
    let big_file = dir.path().join("big.bin");
    let f = std::fs::File::create(&big_file).expect("create big");
    f.set_len(ATTACH_BYTES + 1).expect("set len");

    let mut turn = base_turn(dir.path().to_path_buf());
    turn.text = "Inspect these".to_owned();
    turn.images = vec![img_file];
    turn.files = vec![small_file, big_file.clone()];

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_stream1" } }))
            }
            ("POST", "/api/session/ses_stream1/prompt") => {
                let events = vec![
                    json!({
                        "type": "session.execution.started",
                        "data": { "sessionID": "ses_stream1" }
                    }),
                    json!({
                        "type": "session.step.started",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "model": { "id": "deepseek-flash", "providerID": "deepseek" }
                        }
                    }),
                    json!({
                        "type": "session.tool.input.started",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "id": "call_1",
                            "name": "read"
                        }
                    }),
                    json!({
                        "type": "session.tool.called",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "id": "call_1",
                            "input": { "path": "note.txt" }
                        }
                    }),
                    json!({
                        "type": "session.tool.success",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "id": "call_1",
                            "content": [{ "type": "text", "text": "hello from kettu" }]
                        }
                    }),
                    json!({
                        "type": "session.reasoning.delta",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "ordinal": 0,
                            "delta": "Thinking..."
                        }
                    }),
                    json!({
                        "type": "session.reasoning.ended",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "ordinal": 0,
                            "text": "Thinking..."
                        }
                    }),
                    json!({
                        "type": "session.text.delta",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "ordinal": 0,
                            "delta": "Hello "
                        }
                    }),
                    json!({
                        "type": "session.text.delta",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "ordinal": 0,
                            "delta": "world!"
                        }
                    }),
                    // Duplicate ended payload must NOT re-emit already streamed text.
                    json!({
                        "type": "session.text.ended",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "ordinal": 0,
                            "text": "Hello world!"
                        }
                    }),
                    json!({
                        "type": "session.step.ended",
                        "data": {
                            "sessionID": "ses_stream1",
                            "assistantMessageID": "msg_a1",
                            "finish": "stop",
                            "tokens": {
                                "input": 100,
                                "output": 20,
                                "reasoning": 5,
                                "cache": { "read": 50, "write": 0 }
                            }
                        }
                    }),
                    json!({
                        "type": "session.execution.succeeded",
                        "data": { "sessionID": "ses_stream1" }
                    }),
                ];
                for ev in events {
                    let _ = sse.send(SseCmd::Event(ev));
                }
                HttpReply::json(200, json!({ "data": { "id": "msg_u1" } }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let (_tx, rx) = mpsc::channel();
    let (outcome, events) = run_against_mock(&server, &turn, rx, fast_config());
    assert_eq!(outcome, Ok(Outcome::Completed));

    // Verify prompt payload sent inline PNG + linked note.txt + `@big.bin` in text.
    let prompt_req = server
        .recorded()
        .into_iter()
        .find(|r| r.path == "/api/session/ses_stream1/prompt")
        .expect("prompt request");
    let body = prompt_req.body.expect("prompt body");
    let sent_text = body["text"].as_str().expect("text");
    assert!(sent_text.contains("Inspect these"));
    assert!(sent_text.contains(&format!("@{}", big_file.to_string_lossy())));
    let sent_files = body["files"].as_array().expect("files");
    assert_eq!(sent_files.len(), 2);
    assert!(
        sent_files[0]["uri"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(sent_files[0]["source"]["type"], "inline");
    assert!(
        sent_files[1]["uri"]
            .as_str()
            .unwrap()
            .starts_with("file://")
    );
    assert!(sent_files[1].get("source").is_none());

    // Verify emitted events and deduplication.
    let texts: String = events
        .iter()
        .filter_map(|e| match e {
            Event::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, "Hello world!");

    let reasonings: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Reasoning(r) => Some(r.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasonings, vec!["Thinking..."]);

    assert!(events.iter().any(|e| matches!(
        e,
        Event::Tool { id, status, body, .. }
            if id == "call_1" && status == "completed" && body.contains("hello from kettu")
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Usage(u) if u["total"] == 175 && u["input"] == 100 && u["output"] == 20 && u["thought"] == 5 && u["cacheRead"] == 50
    )));
}

// ---------------------------------------------------------------------------
// 4. Resume, model, effort, mode, and MCP mounting
// ---------------------------------------------------------------------------

#[test]
fn resumes_session_sets_model_effort_mode_and_mounts_mcp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut turn = base_turn(dir.path().to_path_buf());
    turn.resume = Some("ses_existing99".to_owned());
    turn.model = Some("deepseek/deepseek-reasoner".to_owned());
    turn.effort = Some("high".to_owned());
    turn.mode = Some("plan".to_owned());
    turn.mcp_servers = vec![json!({
        "type": "http",
        "name": "my-mcp",
        "url": "http://127.0.0.1:9999/mcp",
        "headers": { "X-Api": "secret" }
    })];

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.4.0" })),
            ("GET", p) if p.starts_with("/api/plugin?") => {
                HttpReply::json(200, json!({ "data": [{ "id": "builtin" }] }))
            }
            ("GET", p) if p.starts_with("/api/model?") => HttpReply::json(
                200,
                json!({
                    "data": [{
                        "id": "deepseek-reasoner",
                        "providerID": "deepseek",
                        "name": "DeepSeek Reasoner",
                        "variants": [{ "id": "low" }, { "id": "high" }],
                        "limit": { "context": 128000 }
                    }]
                }),
            ),
            ("GET", p) if p.starts_with("/api/agent?") => HttpReply::json(
                200,
                json!({
                    "data": [
                        { "id": "build", "name": "Build", "mode": "primary" },
                        { "id": "plan", "name": "Plan", "mode": "primary" }
                    ]
                }),
            ),
            ("GET", p) if p.starts_with("/api/model/default?") => HttpReply::json(
                200,
                json!({ "data": { "id": "deepseek-reasoner", "providerID": "deepseek" } }),
            ),
            ("GET", p) if p.starts_with("/api/command?") => {
                HttpReply::json(200, json!({ "data": [] }))
            }
            ("GET", p) if p.starts_with("/api/skill?") => {
                HttpReply::json(200, json!({ "data": [] }))
            }
            ("GET", "/api/session/ses_existing99") => HttpReply::json(
                200,
                json!({
                    "data": {
                        "id": "ses_existing99",
                        "agent": "build",
                        "location": { "directory": "/work/app" }
                    }
                }),
            ),
            ("PUT", p) if p.starts_with("/api/experimental/mcp/my-mcp?") => {
                HttpReply::json(200, json!({ "ok": true }))
            }
            ("POST", "/api/session/ses_existing99/model") => {
                HttpReply::json(200, json!({ "ok": true }))
            }
            ("POST", "/api/session/ses_existing99/agent") => {
                HttpReply::json(200, json!({ "ok": true }))
            }
            ("POST", "/api/session/ses_existing99/prompt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.succeeded",
                    "data": { "sessionID": "ses_existing99" }
                })));
                HttpReply::json(200, json!({ "data": { "id": "msg_u2" } }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let (_tx, rx) = mpsc::channel();
    let (outcome, events) = run_against_mock(&server, &turn, rx, fast_config());
    assert_eq!(outcome, Ok(Outcome::Completed));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Session(id) if id == "ses_existing99"))
    );

    let recs = server.recorded();
    assert!(
        !recs
            .iter()
            .any(|r| r.method == "POST" && r.path == "/api/session")
    );
    let model_req = recs
        .iter()
        .find(|r| r.path == "/api/session/ses_existing99/model")
        .expect("model post");
    assert_eq!(
        model_req.body.as_ref().unwrap()["model"],
        json!({ "id": "deepseek-reasoner", "providerID": "deepseek", "variant": "high" })
    );
    let agent_req = recs
        .iter()
        .find(|r| r.path == "/api/session/ses_existing99/agent")
        .expect("agent post");
    assert_eq!(agent_req.body.as_ref().unwrap()["agent"], "plan");
    assert!(
        recs.iter()
            .any(|r| r.method == "PUT" && r.path.starts_with("/api/experimental/mcp/my-mcp?"))
    );
}

// ---------------------------------------------------------------------------
// 5. Permissions, unsafe saved patterns, and question forms
// ---------------------------------------------------------------------------

#[test]
fn permission_unsafe_save_pattern_omits_always_and_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());
    let (ctrl_tx, ctrl_rx) = mpsc::channel();

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_perm1" } }))
            }
            ("POST", "/api/session/ses_perm1/prompt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.started",
                    "data": { "sessionID": "ses_perm1" }
                })));
                // Unsafe `rm *` must NOT offer `allow-always`, and forcing `allow-always` must reply `reject`.
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "permission.asked",
                    "data": {
                        "id": "per_unsafe",
                        "sessionID": "ses_perm1",
                        "action": "shell",
                        "resources": ["rm -rf tmp"],
                        "save": ["rm *"]
                    }
                })));
                HttpReply::json(200, json!({ "data": { "id": "msg_p1" } }))
            }
            ("POST", "/api/session/ses_perm1/permission/per_unsafe/reply") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "permission.replied",
                    "data": { "sessionID": "ses_perm1", "requestID": "per_unsafe", "reply": "reject" }
                })));
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.succeeded",
                    "data": { "sessionID": "ses_perm1" }
                })));
                HttpReply::json(200, json!({ "ok": true }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let validated = validate_turn_preflight(&turn).expect("preflight");
    let prompt = build_prompt_payload(&turn).expect("prompt");
    let http = OpenCodeHttp::new(server.url(), TEST_PASSWORD).expect("http");
    let inbox = Arc::new(SharedEventInbox::new());
    let mut ctrl_guard = ControlGuard::start(ctrl_rx, Arc::clone(&inbox)).expect("controls");

    let mut saw_perm = false;
    let mut offered_always = false;
    let mut on_event = |ev: Event| -> DriverResult<()> {
        if let Event::Permission {
            request, options, ..
        } = ev
            && request == "per_unsafe"
        {
            saw_perm = true;
            offered_always = options
                .iter()
                .any(|o| o.get("id").and_then(Value::as_str) == Some(OPTION_ALWAYS));
            // Attempt to send `allow-always` even though it was not offered.
            let _ = ctrl_tx.send(Input::Choice {
                request,
                option: OPTION_ALWAYS.to_owned(),
            });
        }
        Ok(())
    };

    let (outcome, sse_handle) = drive_connected(
        &http,
        &validated,
        &prompt,
        &inbox,
        &mut on_event,
        &fast_config(),
        None,
    );
    let _ = server.sse_tx.send(SseCmd::Close);
    inbox.begin_shutdown();
    if let Some(h) = sse_handle {
        let _ = h.join();
    }
    ctrl_guard.stop();

    assert_eq!(outcome, Ok(Outcome::Completed));
    assert!(saw_perm);
    assert!(!offered_always);
    let reply_req = server
        .recorded()
        .into_iter()
        .find(|r| r.path == "/api/session/ses_perm1/permission/per_unsafe/reply")
        .expect("permission reply");
    assert_eq!(reply_req.body.unwrap()["decision"], "reject");
}

#[test]
fn question_form_answers_choice_and_unsupported_form_cancels_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());
    let (ctrl_tx, ctrl_rx) = mpsc::channel();

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_form1" } }))
            }
            ("POST", "/api/session/ses_form1/prompt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.started",
                    "data": { "sessionID": "ses_form1" }
                })));
                // Unsupported free-text elicitation form must auto-cancel via DELETE.
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "form.created",
                    "data": {
                        "form": {
                            "id": "frm_unsupported",
                            "sessionID": "ses_form1",
                            "title": "Secret input",
                            "fields": [{ "key": "token", "type": "string" }]
                        }
                    }
                })));
                // Supported question form must emit `Event::Permission` and reply with selected option.
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "form.created",
                    "data": {
                        "form": {
                            "id": "frm_q1",
                            "sessionID": "ses_form1",
                            "title": "Color",
                            "metadata": { "kind": "question" },
                            "fields": [{
                                "key": "q0",
                                "title": "Favorite color",
                                "description": "Which color?",
                                "type": "string",
                                "options": [
                                    { "value": "Red", "label": "Red" },
                                    { "value": "Green", "label": "Green" }
                                ]
                            }]
                        }
                    }
                })));
                HttpReply::json(200, json!({ "data": { "id": "msg_f1" } }))
            }
            ("DELETE", "/api/session/ses_form1/form/frm_unsupported") => {
                HttpReply::json(200, json!({ "ok": true }))
            }
            ("POST", "/api/session/ses_form1/form/frm_q1/reply") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "form.replied",
                    "data": { "id": "frm_q1", "sessionID": "ses_form1" }
                })));
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.succeeded",
                    "data": { "sessionID": "ses_form1" }
                })));
                HttpReply::json(200, json!({ "ok": true }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let validated = validate_turn_preflight(&turn).expect("preflight");
    let prompt = build_prompt_payload(&turn).expect("prompt");
    let http = OpenCodeHttp::new(server.url(), TEST_PASSWORD).expect("http");
    let inbox = Arc::new(SharedEventInbox::new());
    let mut ctrl_guard = ControlGuard::start(ctrl_rx, Arc::clone(&inbox)).expect("controls");

    let mut emitted_requests = Vec::new();
    let mut on_event = |ev: Event| -> DriverResult<()> {
        if let Event::Permission {
            request, options, ..
        } = ev
        {
            emitted_requests.push(request.clone());
            assert!(options.iter().any(|o| o["id"] == "answer:1"));
            assert!(options.iter().any(|o| o["id"] == OPTION_OTHER));
            let _ = ctrl_tx.send(Input::Choice {
                request,
                option: "answer:1".to_owned(),
            });
        }
        Ok(())
    };

    let (outcome, sse_handle) = drive_connected(
        &http,
        &validated,
        &prompt,
        &inbox,
        &mut on_event,
        &fast_config(),
        None,
    );
    let _ = server.sse_tx.send(SseCmd::Close);
    inbox.begin_shutdown();
    if let Some(h) = sse_handle {
        let _ = h.join();
    }
    ctrl_guard.stop();

    assert_eq!(outcome, Ok(Outcome::Completed));
    assert_eq!(emitted_requests, vec!["frm_q1"]);

    let recs = server.recorded();
    assert!(recs.iter().any(|r| {
        r.method == "DELETE" && r.path == "/api/session/ses_form1/form/frm_unsupported"
    }));
    let reply = recs
        .iter()
        .find(|r| r.method == "POST" && r.path == "/api/session/ses_form1/form/frm_q1/reply")
        .expect("form reply");
    assert_eq!(
        reply.body.as_ref().unwrap()["answer"],
        json!({ "q0": "Green" })
    );
    let _ = (OPTION_ALLOW, OPTION_REJECT);
}

// ---------------------------------------------------------------------------
// 6. Cancellation and bounded SSE frames
// ---------------------------------------------------------------------------

#[test]
fn cancellation_posts_interrupt_and_returns_cancelled() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());
    let (ctrl_tx, ctrl_rx) = mpsc::channel();

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_cancel1" } }))
            }
            ("POST", "/api/session/ses_cancel1/prompt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.started",
                    "data": { "sessionID": "ses_cancel1" }
                })));
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.text.delta",
                    "data": {
                        "sessionID": "ses_cancel1",
                        "assistantMessageID": "msg_c1",
                        "ordinal": 0,
                        "delta": "partial"
                    }
                })));
                HttpReply::json(200, json!({ "data": { "id": "msg_uc1" } }))
            }
            ("POST", "/api/session/ses_cancel1/interrupt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.interrupted",
                    "data": { "sessionID": "ses_cancel1", "reason": "user" }
                })));
                HttpReply::json(200, json!({ "interrupted": true }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let validated = validate_turn_preflight(&turn).expect("preflight");
    let prompt = build_prompt_payload(&turn).expect("prompt");
    let http = OpenCodeHttp::new(server.url(), TEST_PASSWORD).expect("http");
    let inbox = Arc::new(SharedEventInbox::new());
    let mut ctrl_guard = ControlGuard::start(ctrl_rx, Arc::clone(&inbox)).expect("controls");

    let mut on_event = |ev: Event| -> DriverResult<()> {
        if matches!(ev, Event::Text(_)) {
            let _ = ctrl_tx.send(Input::Cancel);
        }
        Ok(())
    };

    let (outcome, sse_handle) = drive_connected(
        &http,
        &validated,
        &prompt,
        &inbox,
        &mut on_event,
        &fast_config(),
        None,
    );
    let _ = server.sse_tx.send(SseCmd::Close);
    inbox.begin_shutdown();
    if let Some(h) = sse_handle {
        let _ = h.join();
    }
    ctrl_guard.stop();

    assert_eq!(outcome, Ok(Outcome::Cancelled));
    assert!(
        server
            .recorded()
            .iter()
            .any(|r| { r.method == "POST" && r.path == "/api/session/ses_cancel1/interrupt" })
    );
}

#[test]
fn oversized_sse_event_fails_closed_with_frame_too_large() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_big1" } }))
            }
            ("POST", "/api/session/ses_big1/prompt") => {
                let huge = "x".repeat(4096);
                let _ = sse.send(SseCmd::Raw(format!(
                    "data: {{\"type\":\"session.text.delta\",\"data\":{{\"sessionID\":\"ses_big1\",\"delta\":\"{huge}\"}}}}\n\n"
                )));
                HttpReply::json(200, json!({ "data": { "id": "msg_b1" } }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let mut cfg = fast_config();
    cfg.max_sse_event_bytes = 512;
    let (_tx, rx) = mpsc::channel();
    let (outcome, _) = run_against_mock(&server, &turn, rx, cfg);
    assert_eq!(outcome, Err("frame_too_large"));
}

#[test]
fn quiet_sse_stream_times_out_after_turn_starts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let turn = base_turn(dir.path().to_path_buf());

    let server = MockServer::start(
        true,
        Arc::new(|req, sse| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/info") => HttpReply::json(200, json!({ "version": "2.3.2" })),
            ("POST", "/api/session") => {
                HttpReply::json(200, json!({ "data": { "id": "ses_quiet1" } }))
            }
            ("POST", "/api/session/ses_quiet1/prompt") => {
                let _ = sse.send(SseCmd::Event(json!({
                    "type": "session.execution.started",
                    "data": { "sessionID": "ses_quiet1" }
                })));
                HttpReply::json(200, json!({ "data": { "id": "msg_q1" } }))
            }
            _ => HttpReply::json(404, json!({})),
        }),
    );

    let mut cfg = fast_config();
    cfg.quiet_stream_timeout = Duration::from_millis(120);
    let (_tx, rx) = mpsc::channel();
    let (outcome, _) = run_against_mock(&server, &turn, rx, cfg);
    assert_eq!(outcome, Err("stream_timeout"));
}

// ---------------------------------------------------------------------------
// 7. Direct child process spawn, env isolation, and process-tree cleanup
// ---------------------------------------------------------------------------

fn helper_args(helper_name: &str) -> Vec<String> {
    vec![
        "--exact".to_owned(),
        format!("desktop::runtime::opencode::tests::{helper_name}"),
        "--ignored".to_owned(),
        "--nocapture".to_owned(),
    ]
}

fn is_process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        unsafe {
            let _ = CloseHandle(handle);
        }
        status != WAIT_OBJECT_0
    }
    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        unsafe { libc::kill(raw_pid, 0) == 0 }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

#[test]
fn child_process_sets_env_handshake_and_cleans_up_process_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("grandchild.pid");
    let exe = std::env::current_exe().expect("current test exe");
    let args = helper_args("helper_fake_serve_with_grandchild");
    let pid_path_str = pid_file.to_string_lossy().into_owned();

    let mut never_cancel = || false;
    let outcome = ServerProcess::spawn_with_env(
        &exe,
        &args,
        dir.path(),
        &[(
            "KETTU_TEST_GRANDCHILD_PID_FILE".to_owned(),
            Some(pid_path_str),
        )]
        .into(),
        Duration::from_secs(10),
        &mut never_cancel,
    )
    .expect("spawn helper");

    let mut proc = match outcome {
        StartupOutcome::Ready(p) => p,
        StartupOutcome::Cancelled => panic!("unexpected cancel"),
    };
    assert!(validate_loopback_base_url(proc.url()).is_some());
    assert!(!proc.password().is_empty());

    // Wait briefly for helper to write grandchild PID.
    let deadline = Instant::now() + Duration::from_secs(5);
    let grandchild_pid: u32 = loop {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "grandchild pid file not written");
        thread::sleep(Duration::from_millis(20));
    };

    // Force teardown and verify grandchild in the process tree is terminated.
    proc.shutdown(false);
    let reap_deadline = Instant::now() + Duration::from_secs(5);
    while is_process_alive(grandchild_pid) && Instant::now() < reap_deadline {
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !is_process_alive(grandchild_pid),
        "grandchild process {grandchild_pid} leaked after shutdown"
    );
}

#[test]
#[ignore = "helper subprocess invoked by child_process_sets_env_handshake_and_cleans_up_process_tree"]
fn helper_fake_serve_with_grandchild() {
    let pw = std::env::var("OPENCODE_PASSWORD").unwrap_or_default();
    let disable_cfg = std::env::var("OPENCODE_DISABLE_PROJECT_CONFIG").unwrap_or_default();
    assert!(!pw.is_empty(), "OPENCODE_PASSWORD must be set");
    assert_eq!(
        disable_cfg, "1",
        "OPENCODE_DISABLE_PROJECT_CONFIG must be 1"
    );

    let exe = std::env::current_exe().expect("exe");
    let mut cmd = std::process::Command::new(exe);
    cmd.args(helper_args("helper_grandchild_sleeper"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().expect("spawn grandchild");

    if let Ok(path) = std::env::var("KETTU_TEST_GRANDCHILD_PID_FILE") {
        let _ = std::fs::write(path, child.id().to_string());
    }

    // Emit a leading newline so the JSON line is separate from the test harness banner.
    {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out);
        let _ = writeln!(out, "{{\"url\":\"http://127.0.0.1:54321\"}}");
        let _ = out.flush();
    }

    let _ = child.wait();
}

#[test]
#[ignore = "helper grandchild invoked by helper_fake_serve_with_grandchild"]
fn helper_grandchild_sleeper() {
    thread::sleep(Duration::from_secs(60));
}
