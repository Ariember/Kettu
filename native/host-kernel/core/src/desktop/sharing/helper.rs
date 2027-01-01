//! Native Remote Desktop helper process lifecycle (`sh.kettu.remote-desktop`) and
//! Data Lane attachment boundary.
//!
//! Spawns the cryptographically verified binary with a minimal sanitized environment
//! (never leaking shell credentials, API keys, or dev overrides), speaks bounded 1 MiB
//! stdio JSON-line IPC (`kettu.handshake`, `rd.ready`, `rd.probe`, `rd.disconnectAll`, `quit`),
//! and guarantees child termination on stop or drop.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::manifest::{REMOTE_DESKTOP_IPC_PROTOCOL_VERSION, REMOTE_DESKTOP_PLUGIN_ID};
use super::parse::SharingMode;

const READY_TIMEOUT: Duration = Duration::from_secs(10);
const RPC_TIMEOUT: Duration = Duration::from_secs(10);
const QUIT_WAIT: Duration = Duration::from_millis(1_000);
const MAX_STDIO_LINE_BYTES: usize = 1_048_576;

/// OS screen-recording & input-injection permissions reported by the helper.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HelperPermissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

impl HelperPermissions {
    pub fn ready(self, platform: &str) -> bool {
        if platform == "win32" {
            true
        } else {
            self.screen_recording && self.accessibility
        }
    }
}

/// Capabilities and permissions reported by the Remote Desktop helper process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HelperState {
    pub version: Option<String>,
    pub hardware_encoder: bool,
    pub permissions: HelperPermissions,
}

/// Reason a native helper process stopped or failed to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperFailureReason {
    Crashed,
    Missing,
}

/// Current runtime state of the Remote Desktop helper process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HelperRunState {
    #[default]
    Off,
    Starting,
    Running,
    Failed(HelperFailureReason),
}

/// Errors surfaced by `HelperBridge` operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelperError {
    Unavailable,
    Timeout,
}

/// Active viewer summary exposed by an attached Data Lane host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewerSummary {
    pub viewer_count: usize,
    pub controller: Option<String>,
    pub mode: Option<SharingMode>,
}

/// Interface to the local Remote Desktop helper process (implemented by `LocalHelperBridge`
/// and mockable in unit tests).
pub(super) trait HelperBridge: Send {
    fn run_state(&self) -> HelperRunState;
    fn state(&self) -> HelperState;
    fn poll_state(&mut self);
    fn ensure_started(&mut self, binary_path: &Path) -> Result<HelperState, HelperError>;
    fn probe(&mut self) -> Result<HelperState, HelperError>;
    fn disconnect_all(&mut self);
    fn stop(&mut self);
}

/// Live remote Data Lane registration boundary (connects remote Noise/Mux peers to sharing).
pub(super) trait DataLaneAttachment: Send {
    fn register(&mut self) -> Result<(), &'static str>;
    fn revoke(&mut self);
    fn disconnect_all_viewers(&mut self) -> Result<(), &'static str>;
    fn viewers(&self) -> ViewerSummary;
}

/// Builds a minimal sanitized environment for spawning the native helper binary.
/// Never forwards shell environment variables, agent API keys, or binary path overrides.
pub(super) fn sanitized_native_env(platform: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if platform == "win32" {
        let path = match std::env::var("SystemRoot") {
            Ok(root) if !root.is_empty() => format!("{root}\\System32;{root}"),
            _ => "C:\\Windows\\System32;C:\\Windows".to_owned(),
        };
        env.insert("PATH".to_owned(), path);
        for key in ["SystemRoot", "COMSPEC", "USERPROFILE", "TEMP", "TMP"] {
            if let Ok(val) = std::env::var(key)
                && !val.is_empty()
            {
                env.insert(key.to_owned(), val);
            }
        }
    } else {
        env.insert(
            "PATH".to_owned(),
            "/usr/bin:/bin:/usr/sbin:/sbin".to_owned(),
        );
        for key in ["HOME", "TMPDIR"] {
            if let Ok(val) = std::env::var(key)
                && !val.is_empty()
            {
                env.insert(key.to_owned(), val);
            }
        }
    }
    env
}

enum StdioEvent {
    Message(Value),
    Closed,
}

struct RunningHelper {
    binary_path: std::path::PathBuf,
    child: Child,
    stdin: ChildStdin,
    events: Receiver<StdioEvent>,
    reader: Option<JoinHandle<()>>,
}

/// Production helper bridge speaking `kettu.handshake` and `rd.*` JSON-line stdio IPC.
pub(super) struct LocalHelperBridge {
    platform: String,
    run_state: HelperRunState,
    state: HelperState,
    next_request_id: u64,
    running: Option<RunningHelper>,
}

impl LocalHelperBridge {
    pub(super) fn new(platform: impl Into<String>) -> Self {
        Self {
            platform: platform.into(),
            run_state: HelperRunState::Off,
            state: HelperState::default(),
            next_request_id: 1,
            running: None,
        }
    }

    fn apply_state_fields(&mut self, msg: &Value) {
        if let Some(version) = msg.get("version").and_then(Value::as_str)
            && !version.trim().is_empty()
        {
            self.state.version = Some(version.to_owned());
        }
        if let Some(hw) = msg.get("hardwareEncoder").and_then(Value::as_bool) {
            self.state.hardware_encoder = hw;
        }
        if let Some(perms) = msg.get("permissions").and_then(Value::as_object)
            && let (Some(sr), Some(acc)) = (
                perms.get("screenRecording").and_then(Value::as_bool),
                perms.get("accessibility").and_then(Value::as_bool),
            )
        {
            self.state.permissions = HelperPermissions {
                screen_recording: sr,
                accessibility: acc,
            };
        }
    }

    fn write_json_line(stdin: &mut ChildStdin, payload: &Value) -> Result<(), HelperError> {
        let mut line = serde_json::to_string(payload).map_err(|_| HelperError::Unavailable)?;
        if line.len() > MAX_STDIO_LINE_BYTES {
            return Err(HelperError::Unavailable);
        }
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| HelperError::Unavailable)
    }

    fn spawn_and_handshake(&mut self, binary_path: &Path) -> Result<HelperState, HelperError> {
        self.stop();
        self.run_state = HelperRunState::Starting;

        let mut cmd = Command::new(binary_path);
        cmd.env_clear()
            .envs(sanitized_native_env(&self.platform))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }

        let mut child = cmd.spawn().map_err(|_| {
            self.run_state = HelperRunState::Failed(HelperFailureReason::Missing);
            HelperError::Unavailable
        })?;
        let mut stdin = child.stdin.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            self.run_state = HelperRunState::Failed(HelperFailureReason::Missing);
            HelperError::Unavailable
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            self.run_state = HelperRunState::Failed(HelperFailureReason::Missing);
            HelperError::Unavailable
        })?;

        let (tx, rx) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("rd-helper-stdout".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match read_bounded_line(&mut reader, &mut line, MAX_STDIO_LINE_BYTES) {
                        Ok(LineRead::Eof) | Err(_) => {
                            let _ = tx.send(StdioEvent::Closed);
                            break;
                        }
                        Ok(LineRead::Oversized) => continue,
                        Ok(LineRead::Line) => {
                            if let Ok(text) = std::str::from_utf8(&line) {
                                let trimmed = text.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Ok(val) = serde_json::from_str::<Value>(trimmed)
                                    && val
                                        .get("type")
                                        .and_then(Value::as_str)
                                        .is_some_and(|t| !t.trim().is_empty() && t.len() <= 64)
                                {
                                    if tx.send(StdioEvent::Message(val)).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        let handshake = json!({
            "type": "kettu.handshake",
            "protocolVersion": REMOTE_DESKTOP_IPC_PROTOCOL_VERSION,
            "pluginId": REMOTE_DESKTOP_PLUGIN_ID,
        });
        if Self::write_json_line(&mut stdin, &handshake).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
            return Err(HelperError::Unavailable);
        }

        self.running = Some(RunningHelper {
            binary_path: binary_path.to_path_buf(),
            child,
            stdin,
            events: rx,
            reader,
        });

        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let now = Instant::now();
            if now >= deadline {
                self.stop();
                self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
                return Err(HelperError::Timeout);
            }
            let remaining = deadline.saturating_duration_since(now);
            let event = self
                .running
                .as_ref()
                .ok_or(HelperError::Unavailable)?
                .events
                .recv_timeout(remaining);
            match event {
                Ok(StdioEvent::Message(msg)) => match msg.get("type").and_then(Value::as_str) {
                    Some("rd.ready") => {
                        self.apply_state_fields(&msg);
                        self.run_state = HelperRunState::Running;
                        return Ok(self.state.clone());
                    }
                    Some("rd.state") => self.apply_state_fields(&msg),
                    _ => {}
                },
                Ok(StdioEvent::Closed) => {
                    self.stop();
                    self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
                    return Err(HelperError::Unavailable);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.stop();
                    self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
                    return Err(HelperError::Timeout);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.stop();
                    self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
                    return Err(HelperError::Unavailable);
                }
            }
        }
    }
}

impl HelperBridge for LocalHelperBridge {
    fn run_state(&self) -> HelperRunState {
        self.run_state
    }

    fn state(&self) -> HelperState {
        self.state.clone()
    }

    fn poll_state(&mut self) {
        let mut closed = false;
        let mut updates = Vec::new();
        if let Some(running) = self.running.as_mut() {
            while let Ok(event) = running.events.try_recv() {
                match event {
                    StdioEvent::Message(msg) => updates.push(msg),
                    StdioEvent::Closed => {
                        closed = true;
                        break;
                    }
                }
            }
            if !closed && matches!(running.child.try_wait(), Ok(Some(_))) {
                closed = true;
            }
        }
        for msg in updates {
            if matches!(
                msg.get("type").and_then(Value::as_str),
                Some("rd.state" | "rd.ready")
            ) {
                self.apply_state_fields(&msg);
            }
        }
        if closed {
            self.stop();
            self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
        }
    }

    fn ensure_started(&mut self, binary_path: &Path) -> Result<HelperState, HelperError> {
        self.poll_state();
        if self.run_state == HelperRunState::Running
            && self
                .running
                .as_ref()
                .is_some_and(|r| r.binary_path == binary_path)
        {
            return Ok(self.state.clone());
        }
        self.spawn_and_handshake(binary_path)
    }

    fn probe(&mut self) -> Result<HelperState, HelperError> {
        let req_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let req = json!({ "type": "rd.probe", "id": req_id });
        {
            let running = self.running.as_mut().ok_or(HelperError::Unavailable)?;
            Self::write_json_line(&mut running.stdin, &req)?;
        }
        let deadline = Instant::now() + RPC_TIMEOUT;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(HelperError::Timeout);
            }
            let remaining = deadline.saturating_duration_since(now);
            let event = self
                .running
                .as_ref()
                .ok_or(HelperError::Unavailable)?
                .events
                .recv_timeout(remaining);
            match event {
                Ok(StdioEvent::Message(msg)) => match msg.get("type").and_then(Value::as_str) {
                    Some("rd.probe.result")
                        if msg.get("id").and_then(Value::as_u64) == Some(req_id) =>
                    {
                        self.apply_state_fields(&msg);
                        return Ok(self.state.clone());
                    }
                    Some("rd.state") => self.apply_state_fields(&msg),
                    _ => {}
                },
                Ok(StdioEvent::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.stop();
                    self.run_state = HelperRunState::Failed(HelperFailureReason::Crashed);
                    return Err(HelperError::Unavailable);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(HelperError::Timeout),
            }
        }
    }

    fn disconnect_all(&mut self) {
        if let Some(running) = self.running.as_mut() {
            let _ =
                Self::write_json_line(&mut running.stdin, &json!({ "type": "rd.disconnectAll" }));
        }
    }

    fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            let _ = Self::write_json_line(&mut running.stdin, &json!({ "type": "quit" }));
            drop(running.stdin);
            let deadline = Instant::now() + QUIT_WAIT;
            loop {
                match running.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    _ => {
                        let _ = running.child.kill();
                        let _ = running.child.wait();
                        break;
                    }
                }
            }
            if let Some(reader) = running.reader.take() {
                let _ = reader.join();
            }
        }
        self.run_state = HelperRunState::Off;
    }
}

impl Drop for LocalHelperBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

enum LineRead {
    Eof,
    Line,
    Oversized,
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<LineRead> {
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if out.is_empty() && !oversized {
                LineRead::Eof
            } else if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line
            });
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !oversized {
                if out.len().saturating_add(pos) > max_bytes {
                    out.clear();
                    oversized = true;
                } else {
                    out.extend_from_slice(&available[..pos]);
                }
            }
            reader.consume(pos + 1);
            return Ok(if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line
            });
        }
        let len = available.len();
        if !oversized {
            if out.len().saturating_add(len) > max_bytes {
                out.clear();
                oversized = true;
            } else {
                out.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}
