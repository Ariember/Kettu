//! Bounded, safe native adapters for:
//! - Protocol-only ACP session discovery (`session/list`) and verification.
//! - Native session forks via ACP `session/fork` (including Antigravity multi-store routing).
//! - Safe bounded local JSONL transcript fork for Claude Code (`forkedFrom` UUID remapping).
//!
//! Security invariants:
//! - Never spawns a shell (`cmd.exe` / `/bin/sh`) or executes `.cmd`/`.bat` shims directly.
//! - Enforces strict timeouts, bounded line/message limits, and process-tree cleanup
//!   (`WindowsJobGroup` on Windows, `setpgid` + `SIGKILL` on Unix).
//! - Never sends prompts or auto-approves server permission requests.
//! - Never reads or writes files outside validated harness directories.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::desktop::account::store::{is_symlink_or_reparse, read_checked_file, write_file_atomic};
use crate::desktop::agents::catalog::{find_harness, harness_of, is_retired_harness};

use super::super::contract::{normalize_local_path, random_uuid_v4};
use super::super::detect::DetectEnv;
use super::antigravity::agy_gemini_dir;
use super::non_empty_str;
use super::outside::find_claude_transcript;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_PROTOCOL_TIMEOUT: Duration = Duration::from_secs(5);
const SESSION_CLOSE_TIMEOUT_MS: u64 = 500;
const SHUTDOWN_GRACE_MS: u64 = 500;
const MAX_RPC_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_RPC_MESSAGES_PER_CALL: usize = 256;
const PROTOCOL_MAX_PAGES: usize = 10;
const MAX_PROTOCOL_SESSIONS: usize = 500;
const MAX_ID_CHARS: usize = 256;
const MAX_PATH_CHARS: usize = 32_767;
const MAX_CLAUDE_FORK_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CLAUDE_FORK_LINES: usize = 50_000;

const ERR_AUTH_REQUIRED: i64 = -32000;
const ERR_NOT_FOUND: i64 = -32002;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

const SESSION_ARGS_META: &str = "sh.kettu/session-args";
const AGY_APP_DATA_DIR_FLAG: &str = "--app-data-dir";
const DEFAULT_AGY_APP_DATA_DIR: &str = "antigravity-cli";

#[derive(Clone, Debug)]
pub(in crate::desktop::migration) struct AcpCommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
}

#[derive(Clone, Debug)]
pub(in crate::desktop::migration) struct ProtocolListedSession {
    pub session_id: String,
    pub title: Option<String>,
    pub updated_at: Option<String>,
    pub cwd: Option<String>,
    pub can_load: bool,
    pub can_resume: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ForkedClaudeTranscript {
    pub session_id: String,
    pub file_path: PathBuf,
}

#[derive(Default, Clone, Copy, Debug)]
struct AcpCapabilities {
    list_sessions: bool,
    fork_session: bool,
    load_session: bool,
    resume_session: bool,
}

#[derive(Debug)]
enum RpcCallError {
    Rpc { code: i64, message: String },
    Timeout,
    Closed,
    Io,
}

enum BoundedLine {
    Line(Vec<u8>),
    TooLarge,
    Eof,
}

enum LineEvent {
    Line(String),
    TooLarge,
    Eof,
}

#[cfg(test)]
type TestAcpResolver = std::sync::Arc<dyn Fn(&str) -> Option<AcpCommandSpec> + Send + Sync>;

#[cfg(test)]
thread_local! {
    static TEST_ACP_RESOLVER: std::cell::RefCell<Option<TestAcpResolver>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(in crate::desktop::migration) struct TestAcpResolverGuard;

#[cfg(test)]
impl Drop for TestAcpResolverGuard {
    fn drop(&mut self) {
        TEST_ACP_RESOLVER.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
pub(in crate::desktop::migration) fn install_test_acp_resolver(
    resolver: impl Fn(&str) -> Option<AcpCommandSpec> + Send + Sync + 'static,
) -> TestAcpResolverGuard {
    TEST_ACP_RESOLVER.with(|slot| {
        *slot.borrow_mut() = Some(std::sync::Arc::new(resolver));
    });
    TestAcpResolverGuard
}

pub(super) fn supports_acp_launch(harness_id: &str) -> bool {
    acp_args_for_harness(harness_id).is_some()
}

fn acp_args_for_harness(harness_id: &str) -> Option<&'static [&'static str]> {
    match harness_id {
        "antigravity" => Some(&["acp"]),
        "cline" => Some(&["--acp"]),
        "fast-agent" => Some(&["-x"]),
        "minion" => Some(&["acp"]),
        "amp" | "corust-agent" | "deepagents" | "glm" | "mistral-vibe" | "sigit" => Some(&[]),
        "auggie" | "autohand" | "codebuddy" | "copilot" | "dirac" | "gemini" | "qoder"
        | "qoder-cn" | "qwen" => Some(&["--acp"]),
        "bob" | "crow-cli" | "cursor" | "deveco" | "devin" | "dimcode" | "gitlab-duo" | "goose"
        | "hermes" | "kilo" | "kimi" | "kiro" | "minimax" | "muse" | "nova" | "omp"
        | "poolside" | "stakpak" | "vtcode" => Some(&["acp"]),
        "codewhale" => Some(&["serve", "--acp"]),
        "cortex-code" | "doubao" | "trae" => Some(&["acp", "serve"]),
        "droid" => Some(&["exec", "--output-format", "acp-daemon"]),
        "grok" => Some(&["agent", "stdio"]),
        "junie" => Some(&["--acp=true"]),
        "kimchi" => Some(&["--mode", "acp"]),
        _ => None,
    }
}

fn is_windows_device_path(raw: &str) -> bool {
    raw.starts_with("\\\\.\\")
        || raw.starts_with("\\\\?\\")
        || raw.starts_with("//./")
        || raw.starts_with("//?/")
}

fn is_strict_windows_absolute_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
        || (raw.starts_with("\\\\") && !is_windows_device_path(raw))
}

fn is_windows_native_program(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let base = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    match base.rfind('.') {
        Some(pos) if pos > 0 => {
            let ext = &base[pos..];
            ext.eq_ignore_ascii_case(".exe") || ext.eq_ignore_ascii_case(".com")
        }
        _ => false,
    }
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(not(unix))]
    {
        fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
    }
}

fn validate_program_path(raw: &str, is_windows: bool) -> Result<PathBuf, &'static str> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_CHARS
        || raw.chars().any(char::is_control)
        || raw.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err("invalid_request");
    }
    if is_windows {
        if is_windows_device_path(raw) || !is_strict_windows_absolute_path(raw) {
            return Err("invalid_request");
        }
        if !is_windows_native_program(raw) {
            return Err("agent_unavailable");
        }
    } else if !raw.starts_with('/') {
        return Err("invalid_request");
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() || !is_executable_file(&path) {
        return Err("agent_unavailable");
    }
    Ok(path)
}

fn find_program_in_path(cli_command: &str, env: &DetectEnv) -> Option<PathBuf> {
    let raw_path = env.get("PATH")?;
    let sep = if env.is_windows { ';' } else { ':' };
    let exts: Vec<String> = if env.is_windows {
        let mut list = Vec::new();
        if let Some(pathext) = env.get("PATHEXT") {
            for item in pathext.split(';') {
                let clean = item.trim();
                if clean.eq_ignore_ascii_case(".exe") || clean.eq_ignore_ascii_case(".com") {
                    list.push(clean.to_ascii_lowercase());
                }
            }
        }
        if list.is_empty() {
            list.push(".exe".to_owned());
            list.push(".com".to_owned());
        }
        list
    } else {
        Vec::new()
    };

    for dir_raw in raw_path.split(sep) {
        let dir = dir_raw.trim().trim_matches('"');
        if dir.is_empty() {
            continue;
        }
        let dir_path = Path::new(dir);
        if !dir_path.is_absolute() {
            continue;
        }
        if env.is_windows {
            if is_windows_native_program(cli_command) {
                let cand = dir_path.join(cli_command);
                if is_executable_file(&cand) {
                    return Some(cand);
                }
            } else {
                for ext in &exts {
                    let cand = dir_path.join(format!("{cli_command}{ext}"));
                    if is_executable_file(&cand) {
                        return Some(cand);
                    }
                }
            }
        } else {
            let cand = dir_path.join(cli_command);
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn resolve_acp_command(
    harness_id: &str,
    agent_id: &str,
    raw_settings: &Value,
    env: &DetectEnv,
    config_dir: Option<&str>,
    cwd: Option<&Path>,
) -> Result<AcpCommandSpec, &'static str> {
    if harness_id == "fake-agent" || harness_id == "external" || is_retired_harness(harness_id) {
        return Err("agent_unavailable");
    }

    let entry = raw_settings
        .pointer(&format!("/agents/{harness_id}"))
        .and_then(Value::as_object);
    if entry
        .and_then(|e| e.get("uninstalled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Err("agent_unavailable");
    }

    #[cfg(test)]
    if let Some(spec) =
        TEST_ACP_RESOLVER.with(|slot| slot.borrow().as_ref().and_then(|f| f(harness_id)))
    {
        return Ok(spec);
    }

    let base_args = acp_args_for_harness(harness_id).ok_or("agent_unavailable")?;
    let spec = find_harness(harness_id).ok_or("agent_unavailable")?;

    let binary_override = entry
        .and_then(|e| e.get("binaryPath"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let program = if let Some(explicit) = binary_override {
        validate_program_path(explicit, env.is_windows)?
    } else if let Some(cli_env) = spec.cli_env_var.and_then(|k| env.get(k)) {
        validate_program_path(cli_env, env.is_windows)?
    } else if let Some(cli_cmd) = spec.cli_command {
        find_program_in_path(cli_cmd, env).ok_or("agent_unavailable")?
    } else {
        return Err("agent_unavailable");
    };

    let mut args: Vec<String> = base_args.iter().map(|s| (*s).to_owned()).collect();
    let mut env_set: Vec<(String, String)> = Vec::new();
    let mut env_remove: Vec<String> = Vec::new();

    if harness_id == "antigravity" {
        env_set.push(("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned()));
        let is_added = agent_id != harness_id;
        if is_added {
            env_set.push((
                "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_owned(),
                "1".to_owned(),
            ));
            env_remove.push("GEMINI_API_KEY".to_owned());
            env_remove.push("AGY_LLM_GATEWAY_URL".to_owned());
            if let Some(cfg) = config_dir.map(str::trim).filter(|s| !s.is_empty()) {
                let gemini = agy_gemini_dir(cfg, env.is_windows);
                args.push("--gemini-dir".to_owned());
                args.push(gemini.to_string_lossy().into_owned());
            }
        } else {
            env_remove.push("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_owned());
            if let Some(cfg) = config_dir.map(str::trim).filter(|s| !s.is_empty()) {
                let gemini = agy_gemini_dir(cfg, env.is_windows);
                env_set.push((
                    "ANTIGRAVITY_GEMINI_DIR".to_owned(),
                    gemini.to_string_lossy().into_owned(),
                ));
            }
        }
    } else if let Some(cfg) = config_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let env_var = match harness_id {
            "cline" => Some("CLINE_DIR"),
            "cursor" => Some("CURSOR_CONFIG_DIR"),
            "copilot" => Some("COPILOT_HOME"),
            "codebuddy" => Some("CODEBUDDY_CONFIG_DIR"),
            "kimi" => Some("KIMI_SHARE_DIR"),
            "gemini" => Some("GEMINI_CLI_HOME"),
            "omp" => Some("OMP_AGENT_DIR"),
            _ => None,
        };
        if let Some(var) = env_var {
            env_set.push((var.to_owned(), cfg.to_owned()));
        }
    }

    let chosen_cwd = cwd
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .or_else(|| {
            let home = PathBuf::from(&env.home_dir);
            home.is_dir().then_some(home)
        })
        .unwrap_or_else(std::env::temp_dir);

    Ok(AcpCommandSpec {
        program,
        args,
        cwd: chosen_cwd,
        env_set,
        env_remove,
    })
}

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<BoundedLine> {
    let mut out = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            if out.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            return Ok(BoundedLine::Line(out));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len().saturating_add(pos) > limit {
                reader.consume(pos + 1);
                return Ok(BoundedLine::TooLarge);
            }
            out.extend_from_slice(&buf[..pos]);
            reader.consume(pos + 1);
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return Ok(BoundedLine::Line(out));
        }
        if out.len().saturating_add(buf.len()) > limit {
            let len = buf.len();
            reader.consume(len);
            return Ok(BoundedLine::TooLarge);
        }
        let len = buf.len();
        out.extend_from_slice(buf);
        reader.consume(len);
    }
}

struct AcpChild {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl AcpChild {
    fn spawn(spec: &AcpCommandSpec) -> io::Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in &spec.env_remove {
            cmd.env_remove(key);
        }
        for (key, val) in &spec.env_set {
            cmd.env(key, val);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: setpgid(0, 0) is async-signal-safe and isolates the child tree for cleanup.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        #[allow(unused_mut)]
        let mut child = cmd.spawn()?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let job = match crate::pty::windows_job::WindowsJobGroup::create() {
                Ok(job) => job,
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            };
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(err) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err);
                    }
                },
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            cached_status,
            reaped,
        })
    }

    fn wait_until(&mut self, deadline: Instant) -> Option<ExitStatus> {
        if let Some(status) = self.cached_status.take() {
            return Some(status);
        }
        if self.reaped {
            return None;
        }
        let status = wait_child_until(&mut self.child, deadline);
        if status.is_some() {
            self.reaped = true;
        }
        status
    }

    fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        {
            let pid = self.child.id();
            if let Ok(pgid) = i32::try_from(pid)
                && pgid > 0
            {
                // SAFETY: Child was placed in its own process group (pgid == pid) in pre_exec.
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for AcpChild {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_and_reap();
        }
    }
}

#[cfg(windows)]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let wait_ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min((u32::MAX - 1) as u128) as u32;
    if wait_ms > 0 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: child owns a live Windows process handle for this call.
        if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_OBJECT_0 {
            return child.wait().ok();
        }
    }
    child.try_wait().ok().flatten()
}

#[cfg(not(windows))]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    let mut sleep_ms = 1u64;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        thread::sleep(remaining.min(Duration::from_millis(sleep_ms)));
        sleep_ms = (sleep_ms * 2).min(15);
    }
}

struct AcpRpcSession {
    child: AcpChild,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<LineEvent>>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    closed: bool,
}

impl AcpRpcSession {
    fn spawn(spec: &AcpCommandSpec) -> io::Result<Self> {
        let mut child = AcpChild::spawn(spec)?;
        let stdin = child
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing stdin pipe"))?;
        let stdout = child
            .child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing stdout pipe"))?;

        let (tx, rx) = mpsc::sync_channel::<LineEvent>(64);
        let reader = thread::Builder::new()
            .name("kettu-mig-acp-stdout".to_owned())
            .spawn(move || {
                let mut buf = BufReader::new(stdout);
                loop {
                    match read_bounded_line(&mut buf, MAX_RPC_LINE_BYTES) {
                        Ok(BoundedLine::Line(bytes)) => {
                            if let Ok(text) = String::from_utf8(bytes)
                                && tx.send(LineEvent::Line(text)).is_err()
                            {
                                break;
                            }
                        }
                        Ok(BoundedLine::TooLarge) => {
                            let _ = tx.send(LineEvent::TooLarge);
                            break;
                        }
                        Ok(BoundedLine::Eof) | Err(_) => {
                            let _ = tx.send(LineEvent::Eof);
                            break;
                        }
                    }
                }
            })?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            rx: Some(rx),
            reader: Some(reader),
            next_id: 1,
            closed: false,
        })
    }

    fn write_json(&mut self, value: &Value) -> Result<(), RpcCallError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(RpcCallError::Closed);
        };
        let mut line = serde_json::to_string(value).map_err(|_| RpcCallError::Io)?;
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| RpcCallError::Closed)
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<Value, RpcCallError> {
        if Instant::now() >= deadline {
            return Err(RpcCallError::Timeout);
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.write_json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;

        for _ in 0..MAX_RPC_MESSAGES_PER_CALL {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RpcCallError::Timeout);
            }
            let Some(rx) = self.rx.as_ref() else {
                return Err(RpcCallError::Closed);
            };
            let line = match rx.recv_timeout(remaining) {
                Ok(LineEvent::Line(text)) => text,
                Ok(LineEvent::TooLarge) => return Err(RpcCallError::Io),
                Ok(LineEvent::Eof) => return Err(RpcCallError::Closed),
                Err(RecvTimeoutError::Timeout) => return Err(RpcCallError::Timeout),
                Err(RecvTimeoutError::Disconnected) => return Err(RpcCallError::Closed),
            };
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            // Respond safely to any server-initiated RPC request without ever granting permissions.
            if let Some(req_method) = obj.get("method").and_then(Value::as_str) {
                if let Some(req_id) = obj.get("id").filter(|v| !v.is_null()) {
                    if req_method == "session/request_permission" {
                        let _ = self.write_json(&json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": { "outcome": { "outcome": "cancelled" } },
                        }));
                    } else {
                        let _ = self.write_json(&json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": ERR_METHOD_NOT_FOUND,
                                "message": "Method not found",
                            },
                        }));
                    }
                }
                continue;
            }
            if obj.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
                let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32001);
                let message = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("RPC error")
                    .to_owned();
                return Err(RpcCallError::Rpc { code, message });
            }
            return Ok(obj.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(RpcCallError::Io)
    }

    fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        drop(self.stdin.take());
        let grace = Instant::now() + Duration::from_millis(SHUTDOWN_GRACE_MS);
        if self.child.wait_until(grace).is_none() {
            self.child.terminate_and_reap();
        }
        drop(self.rx.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for AcpRpcSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn parse_capabilities(init: &Value) -> AcpCapabilities {
    let caps = init.get("agentCapabilities").and_then(Value::as_object);
    let session_caps = caps
        .and_then(|c| c.get("sessionCapabilities"))
        .and_then(Value::as_object);
    let truthy =
        |v: Option<&Value>| v.is_some_and(|val| !val.is_null() && *val != Value::Bool(false));
    AcpCapabilities {
        list_sessions: truthy(session_caps.and_then(|s| s.get("list")))
            || caps
                .and_then(|c| c.get("listSessions"))
                .and_then(Value::as_bool)
                == Some(true),
        fork_session: truthy(session_caps.and_then(|s| s.get("fork")))
            || caps
                .and_then(|c| c.get("forkSession"))
                .and_then(Value::as_bool)
                == Some(true),
        load_session: caps
            .and_then(|c| c.get("loadSession"))
            .and_then(Value::as_bool)
            == Some(true),
        resume_session: truthy(session_caps.and_then(|s| s.get("resume")))
            || caps
                .and_then(|c| c.get("resumeSession"))
                .and_then(Value::as_bool)
                == Some(true),
    }
}

fn initialize_acp(
    rpc: &mut AcpRpcSession,
    deadline: Instant,
) -> Result<AcpCapabilities, &'static str> {
    let init = rpc
        .request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": {
                    "name": "Oinas",
                    "title": "Oinas",
                    "version": APP_VERSION,
                },
                "clientCapabilities": {},
            }),
            deadline,
        )
        .map_err(|_| "agent_unavailable")?;
    let proto_ok = init
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .is_none_or(|v| v == 1 || v == 2);
    if !proto_ok {
        return Err("agent_unavailable");
    }
    Ok(parse_capabilities(&init))
}

fn is_valid_session_id(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= MAX_ID_CHARS && !raw.chars().any(char::is_control)
}

fn is_safe_app_data_dir(raw: &str) -> bool {
    !raw.is_empty()
        && raw != "."
        && raw != ".."
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(in crate::desktop::migration) fn list_sessions_with_command(
    spec: &AcpCommandSpec,
    cwd: Option<&str>,
    fallback_cwd: Option<&str>,
    is_windows: bool,
    timeout: Duration,
) -> Result<Vec<ProtocolListedSession>, &'static str> {
    let deadline = Instant::now() + timeout;
    let mut rpc = AcpRpcSession::spawn(spec).map_err(|_| "agent_unavailable")?;
    let caps = initialize_acp(&mut rpc, deadline)?;
    if !caps.list_sessions {
        rpc.shutdown();
        return Err("agent_unavailable");
    }

    let mut effective_cwd = cwd.map(str::to_owned);
    let mut cursor: Option<String> = None;
    let mut seen_cursors: HashSet<Option<String>> = HashSet::new();
    let mut out = Vec::new();

    for step in 0..PROTOCOL_MAX_PAGES {
        if out.len() >= MAX_PROTOCOL_SESSIONS || !seen_cursors.insert(cursor.clone()) {
            break;
        }
        let build_params = |c: Option<&str>, cur: Option<&str>| {
            let mut m = Map::new();
            if let Some(dir) = c {
                m.insert("cwd".to_owned(), json!(dir));
            }
            if let Some(next) = cur {
                m.insert("cursor".to_owned(), json!(next));
            }
            Value::Object(m)
        };

        let page_res = rpc.request(
            "session/list",
            build_params(effective_cwd.as_deref(), cursor.as_deref()),
            deadline,
        );
        let page = match page_res {
            Ok(val) => val,
            Err(RpcCallError::Rpc {
                code: ERR_AUTH_REQUIRED,
                ..
            }) => {
                rpc.shutdown();
                return Err("agent_unavailable");
            }
            Err(RpcCallError::Rpc { .. })
                if step == 0
                    && effective_cwd.is_none()
                    && cursor.is_none()
                    && fallback_cwd.is_some() =>
            {
                effective_cwd = fallback_cwd.map(str::to_owned);
                match rpc.request(
                    "session/list",
                    build_params(effective_cwd.as_deref(), None),
                    deadline,
                ) {
                    Ok(val) => val,
                    Err(_) => {
                        rpc.shutdown();
                        return Err("agent_unavailable");
                    }
                }
            }
            Err(_) => {
                rpc.shutdown();
                return Err("agent_unavailable");
            }
        };

        if let Some(items) = page.get("sessions").and_then(Value::as_array) {
            for item in items {
                if out.len() >= MAX_PROTOCOL_SESSIONS {
                    break;
                }
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(sid) =
                    non_empty_str(obj.get("sessionId")).filter(|s| is_valid_session_id(s))
                else {
                    continue;
                };
                let title = non_empty_str(obj.get("title")).map(str::to_owned);
                let updated_at = non_empty_str(obj.get("updatedAt")).map(str::to_owned);
                let item_cwd = non_empty_str(obj.get("cwd"))
                    .map(|c| normalize_local_path(c, is_windows))
                    .filter(|s| !s.is_empty());
                out.push(ProtocolListedSession {
                    session_id: sid.to_owned(),
                    title,
                    updated_at,
                    cwd: item_cwd,
                    can_load: caps.load_session,
                    can_resume: caps.resume_session,
                });
            }
        }

        let next = non_empty_str(page.get("nextCursor")).map(str::to_owned);
        if next.is_none() {
            break;
        }
        cursor = next;
    }

    rpc.shutdown();
    Ok(out)
}

pub(super) fn list_protocol_sessions(
    raw_settings: &Value,
    env: &DetectEnv,
    harness_id: &str,
    agent_id: &str,
    config_dir: Option<&str>,
    cwd: Option<&str>,
    fallback_cwd: Option<&str>,
) -> Result<Vec<ProtocolListedSession>, &'static str> {
    let spawn_cwd = cwd.or(fallback_cwd).map(Path::new);
    let spec = resolve_acp_command(
        harness_id,
        agent_id,
        raw_settings,
        env,
        config_dir,
        spawn_cwd,
    )?;
    list_sessions_with_command(
        &spec,
        cwd,
        fallback_cwd,
        env.is_windows,
        DEFAULT_PROTOCOL_TIMEOUT,
    )
}

pub(super) fn find_protocol_session(
    raw_settings: &Value,
    env: &DetectEnv,
    harness_id: &str,
    agent_id: &str,
    config_dir: Option<&str>,
    cwd_hint: Option<&str>,
    session_id: &str,
) -> Result<Option<ProtocolListedSession>, &'static str> {
    let listed = list_protocol_sessions(
        raw_settings,
        env,
        harness_id,
        agent_id,
        config_dir,
        None,
        cwd_hint,
    )?;
    Ok(listed.into_iter().find(|s| s.session_id == session_id))
}

pub(in crate::desktop::migration) fn fork_acp_session_with_command(
    spec: &AcpCommandSpec,
    session_id: &str,
    cwd: &str,
    agy_app_data_dir: Option<&str>,
    timeout: Duration,
) -> Result<String, &'static str> {
    if !is_valid_session_id(session_id) || cwd.trim().is_empty() {
        return Err("invalid_request");
    }
    let deadline = Instant::now() + timeout;
    let mut rpc = AcpRpcSession::spawn(spec).map_err(|_| "agent_unavailable")?;
    let caps = initialize_acp(&mut rpc, deadline)?;
    if !caps.fork_session {
        rpc.shutdown();
        return Err("agent_unavailable");
    }

    let mut params = Map::new();
    params.insert("sessionId".to_owned(), json!(session_id));
    params.insert("cwd".to_owned(), json!(cwd));
    params.insert("mcpServers".to_owned(), json!([]));
    if let Some(dir) = agy_app_data_dir
        && dir != DEFAULT_AGY_APP_DATA_DIR
        && is_safe_app_data_dir(dir)
    {
        params.insert(
            "_meta".to_owned(),
            json!({
                SESSION_ARGS_META: {
                    AGY_APP_DATA_DIR_FLAG: dir,
                },
            }),
        );
    }

    let res = rpc.request("session/fork", Value::Object(params), deadline);
    let reply = match res {
        Ok(val) => val,
        Err(RpcCallError::Rpc { code, message }) => {
            rpc.shutdown();
            let lower = message.to_ascii_lowercase();
            if code == ERR_NOT_FOUND || lower.contains("not found") {
                return Err("not_found");
            }
            if code == ERR_INVALID_PARAMS {
                return Err("invalid_request");
            }
            return Err("agent_unavailable");
        }
        Err(_) => {
            rpc.shutdown();
            return Err("agent_unavailable");
        }
    };

    let Some(new_id) = non_empty_str(reply.get("sessionId"))
        .filter(|s| is_valid_session_id(s))
        .map(str::to_owned)
    else {
        rpc.shutdown();
        return Err("request_failed");
    };

    // Close the temporary forked session handle before terminating the worker.
    let close_deadline =
        deadline.min(Instant::now() + Duration::from_millis(SESSION_CLOSE_TIMEOUT_MS));
    let _ = rpc.request(
        "session/close",
        json!({ "sessionId": new_id }),
        close_deadline,
    );
    rpc.shutdown();
    Ok(new_id)
}

pub(super) fn fork_acp_session(
    raw_settings: &Value,
    env: &DetectEnv,
    harness_id: &str,
    agent_id: &str,
    config_dir: Option<&str>,
    cwd: &str,
    session_id: &str,
    agy_app_data_dir: Option<&str>,
) -> Result<String, &'static str> {
    let spec = resolve_acp_command(
        harness_id,
        agent_id,
        raw_settings,
        env,
        config_dir,
        Some(Path::new(cwd)),
    )?;
    fork_acp_session_with_command(
        &spec,
        session_id,
        cwd,
        agy_app_data_dir,
        DEFAULT_PROTOCOL_TIMEOUT,
    )
}

/// Safely forks a local Claude Code JSONL transcript under `<config_dir>/projects`
/// without mutating the source file or any external lock files.
///
/// Mirrors `@anthropic-ai/claude-agent-sdk` `forkSession` record semantics read by
/// `src/agent-host/claude/rewind.ts` (`sessionId`, remapped `uuid`/`parentUuid`/
/// `logicalParentUuid`, and `forkedFrom: { sessionId, messageUuid }`).
pub(super) fn fork_claude_transcript(
    config_dir: &str,
    cwd: Option<&str>,
    source_session_id: &str,
    source_file_hint: Option<&Path>,
) -> Result<ForkedClaudeTranscript, &'static str> {
    if !is_valid_session_id(source_session_id) {
        return Err("invalid_request");
    }
    let projects_root = Path::new(config_dir).join("projects");
    let canon_root = fs::canonicalize(&projects_root).map_err(|_| "not_found")?;

    let source_path = source_file_hint
        .map(Path::to_path_buf)
        .or_else(|| find_claude_transcript(config_dir, cwd, source_session_id))
        .ok_or("not_found")?;

    let lmeta = fs::symlink_metadata(&source_path).map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() {
        return Err("operation_restricted");
    }
    let canon_source = fs::canonicalize(&source_path).map_err(|_| "not_found")?;
    if !canon_source.starts_with(&canon_root) {
        return Err("operation_restricted");
    }
    let parent_dir = canon_source.parent().ok_or("operation_restricted")?;
    if !parent_dir.starts_with(&canon_root) {
        return Err("operation_restricted");
    }

    let bytes = read_checked_file(&canon_source, MAX_CLAUDE_FORK_BYTES)
        .map_err(|_| "request_failed")?
        .ok_or("not_found")?;
    let text = String::from_utf8_lossy(&bytes);

    let mut records: Vec<Map<String, Value>> = Vec::new();
    let mut uuid_map: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if records.len() >= MAX_CLAUDE_FORK_LINES {
            return Err("request_failed");
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(orig_uuid) = obj.get("uuid").and_then(Value::as_str)
            && !orig_uuid.is_empty()
            && !uuid_map.contains_key(orig_uuid)
        {
            uuid_map.insert(orig_uuid.to_owned(), random_uuid_v4()?);
        }
        records.push(obj);
    }

    if records.is_empty() {
        return Err("not_found");
    }

    let new_session_id = random_uuid_v4()?;
    let target_path = parent_dir.join(format!("{new_session_id}.jsonl"));
    if target_path.exists() {
        return Err("request_failed");
    }

    let mut out = String::with_capacity(bytes.len().saturating_add(records.len() * 64));
    for mut obj in records {
        obj.insert("sessionId".to_owned(), json!(new_session_id));
        if let Some(orig_uuid) = obj
            .get("uuid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            && let Some(new_uuid) = uuid_map.get(&orig_uuid)
        {
            obj.insert("uuid".to_owned(), json!(new_uuid));
            obj.insert(
                "forkedFrom".to_owned(),
                json!({
                    "sessionId": source_session_id,
                    "messageUuid": orig_uuid,
                }),
            );
        }
        for link_key in ["parentUuid", "logicalParentUuid"] {
            if let Some(old_link) = obj
                .get(link_key)
                .and_then(Value::as_str)
                .and_then(|s| uuid_map.get(s))
                .cloned()
            {
                obj.insert(link_key.to_owned(), json!(old_link));
            }
        }
        let serialized =
            serde_json::to_string(&Value::Object(obj)).map_err(|_| "request_failed")?;
        out.push_str(&serialized);
        out.push('\n');
    }

    write_file_atomic(&target_path, out.as_bytes())?;
    Ok(ForkedClaudeTranscript {
        session_id: new_session_id,
        file_path: target_path,
    })
}

pub(super) fn target_supports_native_fork(target_agent_id: &str, source_harness: &str) -> bool {
    let target_harness = harness_of(target_agent_id);
    if target_harness == "claude-code" && source_harness == "claude-code" {
        return true;
    }
    supports_acp_launch(target_harness)
}
