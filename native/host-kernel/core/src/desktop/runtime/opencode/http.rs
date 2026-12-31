//! Localhost-only HTTP/SSE client and bounded priority event inbox for OpenCode.
//!
//! Enforces `no_proxy()`, `redirect::Policy::none()`, strict `http://127.0.0.1:<port>`
//! targeting, Basic authentication without secret leakage, and bounded streaming via
//! `crate::protocol::AgentDecoder`.

use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use reqwest::Method;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::Value;

use crate::protocol::AgentDecoder;

use super::super::{DriverResult, Input};
use super::preflight::has_any_control_chars;
use super::process::validate_loopback_base_url;

const OPENCODE_USER: &str = "opencode";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Matches `QUIET_STREAM_MS` in `src/agent-host/opencode/server.ts` (heartbeats every 15s).
pub(super) const QUIET_STREAM_TIMEOUT: Duration = Duration::from_secs(45);
/// Matches `LOADING_RETRIES` / `LOADING_RETRY_MS` in `src/agent-host/opencode/connection.ts`.
const LOADING_RETRIES: usize = 8;
const LOADING_RETRY_DELAY: Duration = Duration::from_millis(500);
const CONTROL_POLL_INTERVAL: Duration = Duration::from_millis(15);

const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_BUFFERED_EVENTS: usize = 512;
const SSE_READ_CHUNK_BYTES: usize = 8 * 1024;

#[derive(Debug)]
pub(super) enum HttpError {
    InvalidEndpoint,
    RedirectRejected,
    Transport,
    ResponseTooLarge,
    InvalidJson,
    Server {
        status: u16,
        tag: Option<String>,
        message: String,
    },
}

impl HttpError {
    pub(super) fn status(&self) -> Option<u16> {
        match self {
            Self::Server { status, .. } => Some(*status),
            _ => None,
        }
    }

    pub(super) fn tag(&self) -> Option<&str> {
        match self {
            Self::Server { tag, .. } => tag.as_deref(),
            _ => None,
        }
    }

    pub(super) fn is_auth(&self) -> bool {
        matches!(self.status(), Some(401 | 403))
    }

    pub(super) fn is_loading(&self) -> bool {
        self.status() == Some(503)
    }

    pub(super) fn to_driver_err(&self) -> &'static str {
        match self {
            Self::InvalidEndpoint => "invalid_request",
            Self::RedirectRejected => "redirect_rejected",
            Self::ResponseTooLarge => "response_too_large",
            Self::InvalidJson => "invalid_response",
            Self::Transport => "connection_failed",
            Self::Server { status, tag, .. } => {
                if *status == 401 || *status == 403 {
                    "auth_required"
                } else if tag.as_deref() == Some("SessionNotFoundError") || *status == 404 {
                    "session_not_found"
                } else {
                    "request_failed"
                }
            }
        }
    }
}

/// Blocking localhost-only HTTP client for OpenCode's server API.
/// Never logs or exposes `auth_header`.
pub(super) struct OpenCodeHttp {
    base_url: String,
    auth_header: String,
    rpc_client: Client,
    sse_client: Client,
}

impl OpenCodeHttp {
    pub(super) fn new(base_url: &str, password: &str) -> DriverResult<Self> {
        Self::with_timeouts(base_url, password, CONNECT_TIMEOUT, REQUEST_TIMEOUT)
    }

    fn with_timeouts(
        base_url: &str,
        password: &str,
        connect_timeout: Duration,
        request_timeout: Duration,
    ) -> DriverResult<Self> {
        let valid = validate_loopback_base_url(base_url).ok_or("invalid_request")?;
        if password.is_empty() || has_any_control_chars(password) {
            return Err("invalid_request");
        }
        let creds = format!("{OPENCODE_USER}:{password}");
        let auth_header = format!("Basic {}", BASE64_STANDARD.encode(creds.as_bytes()));

        let rpc_client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(connect_timeout)
            .timeout(request_timeout)
            .build()
            .map_err(|_| "http_client_failed")?;

        let sse_client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(connect_timeout)
            .build()
            .map_err(|_| "http_client_failed")?;

        Ok(Self {
            base_url: valid.to_owned(),
            auth_header,
            rpc_client,
            sse_client,
        })
    }

    fn build_url(&self, path: &str) -> Result<String, HttpError> {
        if !path.starts_with('/')
            || path.starts_with("//")
            || has_any_control_chars(path)
            || path.chars().any(char::is_whitespace)
        {
            return Err(HttpError::InvalidEndpoint);
        }
        Ok(format!("{}{}", self.base_url, path))
    }

    /// Sends one bounded JSON request to the loopback OpenCode server.
    pub(super) fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>, HttpError> {
        let url = self.build_url(path)?;
        let mut req = self
            .rpc_client
            .request(method, url)
            .header(AUTHORIZATION, &self.auth_header);

        if let Some(payload) = body {
            let bytes = serde_json::to_vec(payload).map_err(|_| HttpError::InvalidJson)?;
            req = req.header(CONTENT_TYPE, "application/json").body(bytes);
        }

        let mut resp = req.send().map_err(|_| HttpError::Transport)?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(HttpError::RedirectRejected);
        }

        let mut raw = Vec::new();
        (&mut resp)
            .take((MAX_HTTP_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|_| HttpError::Transport)?;
        if raw.len() > MAX_HTTP_RESPONSE_BYTES {
            return Err(HttpError::ResponseTooLarge);
        }

        let text = String::from_utf8_lossy(&raw);
        if !status.is_success() {
            return Err(parse_server_error(status.as_u16(), &text));
        }

        if text.trim().is_empty() {
            return Ok(None);
        }
        let parsed: Value = serde_json::from_str(&text).map_err(|_| HttpError::InvalidJson)?;
        Ok(Some(parsed))
    }

    /// Retries `503` responses while OpenCode is still loading a folder's plugins,
    /// matching `loaded()` in `src/agent-host/opencode/connection.ts`.
    pub(super) fn request_loaded(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        inbox: &SharedEventInbox,
    ) -> Result<Option<Value>, HttpError> {
        for attempt in 0..=LOADING_RETRIES {
            match self.request(method.clone(), path, body) {
                Ok(val) => return Ok(val),
                Err(err) if err.is_loading() && attempt < LOADING_RETRIES => {
                    if inbox.has_cancel() {
                        return Err(err);
                    }
                    thread::sleep(LOADING_RETRY_DELAY);
                }
                Err(err) => return Err(err),
            }
        }
        Err(HttpError::Transport)
    }

    /// Opens the live SSE stream (`GET /api/event`) on a dedicated reader thread
    /// pushing parsed events into `inbox` with bounded backpressure.
    pub(super) fn start_sse(
        &self,
        inbox: Arc<SharedEventInbox>,
        max_event_bytes: usize,
    ) -> DriverResult<JoinHandle<()>> {
        let url = self
            .build_url("/api/event")
            .map_err(|_| "invalid_request")?;
        let client = self.sse_client.clone();
        let auth = self.auth_header.clone();

        thread::Builder::new()
            .name("kettu-opencode-sse".to_owned())
            .spawn(move || {
                read_sse_stream(client, url, auth, inbox, max_event_bytes);
            })
            .map_err(|_| "spawn_failed")
    }
}

fn parse_server_error(status: u16, text: &str) -> HttpError {
    let mut tag = None;
    let mut message = text.chars().take(500).collect::<String>();
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) {
        if let Some(t) = obj.get("_tag").and_then(Value::as_str) {
            tag = Some(t.to_owned());
        }
        if let Some(m) = obj.get("message").and_then(Value::as_str) {
            message = m.chars().take(500).collect();
        }
    }
    HttpError::Server {
        status,
        tag,
        message,
    }
}

pub(super) enum InboxItem {
    Cancel,
    Choice { request: String, option: String },
    Event(Value),
    StreamError(&'static str),
    StreamClosed,
    Timeout,
}

enum SseQueueItem {
    Event(Value),
    Error(&'static str),
}

struct InboxState {
    controls: VecDeque<Input>,
    events: VecDeque<SseQueueItem>,
    stream_closed: bool,
    shutdown: bool,
    last_activity: Instant,
}

pub(super) struct SharedEventInbox {
    state: Mutex<InboxState>,
    notify_recv: Condvar,
    notify_space: Condvar,
}

impl SharedEventInbox {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(InboxState {
                controls: VecDeque::new(),
                events: VecDeque::new(),
                stream_closed: false,
                shutdown: false,
                last_activity: Instant::now(),
            }),
            notify_recv: Condvar::new(),
            notify_space: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn push_control(&self, input: Input) {
        let mut guard = self.lock();
        if guard.shutdown {
            return;
        }
        guard.controls.push_back(input);
        self.notify_recv.notify_one();
    }

    pub(super) fn has_cancel(&self) -> bool {
        let guard = self.lock();
        guard
            .controls
            .iter()
            .any(|input| matches!(input, Input::Cancel))
    }

    pub(super) fn touch_activity(&self) {
        let mut guard = self.lock();
        guard.last_activity = Instant::now();
    }

    pub(super) fn last_activity(&self) -> Instant {
        self.lock().last_activity
    }

    fn push_sse(&self, item: SseQueueItem) -> bool {
        let mut guard = self.lock();
        guard.last_activity = Instant::now();
        while !guard.shutdown && guard.events.len() >= MAX_BUFFERED_EVENTS {
            guard = self
                .notify_space
                .wait(guard)
                .unwrap_or_else(|e| e.into_inner());
        }
        if guard.shutdown {
            return false;
        }
        guard.events.push_back(item);
        self.notify_recv.notify_one();
        true
    }

    fn mark_stream_closed(&self) {
        let mut guard = self.lock();
        guard.stream_closed = true;
        self.notify_recv.notify_all();
    }

    pub(super) fn begin_shutdown(&self) {
        let mut guard = self.lock();
        guard.shutdown = true;
        guard.controls.clear();
        guard.events.clear();
        self.notify_space.notify_all();
        self.notify_recv.notify_all();
    }

    fn pop_ready(&self, guard: &mut InboxState) -> Option<InboxItem> {
        if let Some(pos) = guard
            .controls
            .iter()
            .position(|input| matches!(input, Input::Cancel))
        {
            let _ = guard.controls.remove(pos);
            return Some(InboxItem::Cancel);
        }
        while let Some(ctrl) = guard.controls.pop_front() {
            if let Input::Choice { request, option } = ctrl {
                return Some(InboxItem::Choice { request, option });
            }
        }
        if let Some(item) = guard.events.pop_front() {
            self.notify_space.notify_one();
            return Some(match item {
                SseQueueItem::Event(val) => InboxItem::Event(val),
                SseQueueItem::Error(err) => InboxItem::StreamError(err),
            });
        }
        if guard.stream_closed {
            return Some(InboxItem::StreamClosed);
        }
        None
    }

    pub(super) fn recv(&self, timeout: Duration) -> InboxItem {
        let mut guard = self.lock();
        if let Some(ready) = self.pop_ready(&mut guard) {
            return ready;
        }
        if timeout.is_zero() {
            return InboxItem::Timeout;
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(ready) = self.pop_ready(&mut guard) {
                return ready;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return InboxItem::Timeout;
            }
            let (next, result) = self
                .notify_recv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
            if let Some(ready) = self.pop_ready(&mut guard) {
                return ready;
            }
            if result.timed_out() {
                return InboxItem::Timeout;
            }
        }
    }
}

/// Spawns a background thread that forwards `controls` into `inbox` until stopped.
pub(super) fn spawn_control_forwarder(
    controls: Receiver<Input>,
    inbox: Arc<SharedEventInbox>,
    stop: Arc<AtomicBool>,
) -> DriverResult<JoinHandle<()>> {
    thread::Builder::new()
        .name("kettu-opencode-controls".to_owned())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match controls.recv_timeout(CONTROL_POLL_INTERVAL) {
                    Ok(input) => {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        inbox.push_control(input);
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|_| "spawn_failed")
}

fn read_sse_stream(
    client: Client,
    url: String,
    auth: String,
    inbox: Arc<SharedEventInbox>,
    max_event_bytes: usize,
) {
    let Ok(mut decoder) = AgentDecoder::new("sse", max_event_bytes) else {
        let _ = inbox.push_sse(SseQueueItem::Error("invalid_request"));
        inbox.mark_stream_closed();
        return;
    };

    let response = client
        .get(&url)
        .header(AUTHORIZATION, &auth)
        .header(ACCEPT, "text/event-stream")
        .send();

    let mut resp = match response {
        Ok(r) => r,
        Err(_) => {
            let _ = inbox.push_sse(SseQueueItem::Error("stream_connect_failed"));
            inbox.mark_stream_closed();
            return;
        }
    };

    let status = resp.status();
    if status.is_redirection() {
        let _ = inbox.push_sse(SseQueueItem::Error("redirect_rejected"));
        inbox.mark_stream_closed();
        return;
    }
    if !status.is_success() {
        let err = if status.as_u16() == 401 || status.as_u16() == 403 {
            "auth_required"
        } else {
            "stream_connect_failed"
        };
        let _ = inbox.push_sse(SseQueueItem::Error(err));
        inbox.mark_stream_closed();
        return;
    }

    inbox.touch_activity();
    let mut buf = [0u8; SSE_READ_CHUNK_BYTES];
    loop {
        match resp.read(&mut buf) {
            Ok(0) => {
                for record in decoder.finish() {
                    if !deliver_sse_record(&inbox, record) {
                        break;
                    }
                }
                break;
            }
            Ok(n) => {
                inbox.touch_activity();
                let mut keep_going = true;
                for record in decoder.push(&buf[..n]) {
                    if !deliver_sse_record(&inbox, record) {
                        keep_going = false;
                        break;
                    }
                }
                if !keep_going {
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = inbox.push_sse(SseQueueItem::Error("stream_io_error"));
                break;
            }
        }
    }

    inbox.mark_stream_closed();
}

fn deliver_sse_record(inbox: &SharedEventInbox, record: Option<String>) -> bool {
    let Some(data) = record else {
        let _ = inbox.push_sse(SseQueueItem::Error("frame_too_large"));
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(&data) else {
        return true;
    };
    if value.get("type").and_then(Value::as_str).is_none() {
        return true;
    }
    inbox.push_sse(SseQueueItem::Event(value))
}
