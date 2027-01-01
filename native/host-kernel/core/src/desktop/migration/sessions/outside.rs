//! External Claude Code holder detection and prompt-cache / last-request inspection.
//!
//! Strictly read-only: reads only settings, usage metadata, and process lock files
//! (`<configDir>/sessions/<pid>.json`), never mutating external directories or
//! calling live services.
//! Mirrors `src/agent-host/outside-sessions.ts`, `src/agent-host/prompt-cache.ts`,
//! `src/agent-host/claude/entrypoint.ts`, and `src/agent-host/sessions/config-values.ts`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::desktop::account::store::read_checked_file;

use super::super::detect::DetectEnv;
use super::{non_empty_str, parse_timestamp_ms};

pub(super) const CLAUDE_HOT_WINDOW_MS: i64 = 65 * 60_000;

const MINUTE_MS: i64 = 60_000;
const TAIL_LIMIT: usize = 1 << 20;
const CHUNK_SIZE: usize = 64 * 1024;
const FOLDER_LIMIT: usize = 200;
const MAX_HOLDER_FILE_BYTES: u64 = 64 * 1024;
const ENTRYPOINT_VARIABLE: &str = "CLAUDE_CODE_ENTRYPOINT";
const KETTU_ENTRYPOINT: &str = "kettu";
const KETTU_SDK_ENTRYPOINT: &str = "sdk-ts";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LastRequest {
    pub at: i64,
    pub ttl: Option<i64>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
    pub mode: Option<String>,
    #[allow(dead_code)]
    pub context: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ClaudeHolder {
    pub pid: u32,
    #[allow(dead_code)]
    pub entrypoint: Option<String>,
    #[allow(dead_code)]
    pub busy: bool,
}

fn is_claude_code_label(label: &str) -> bool {
    matches!(label, "cli" | "mcp" | "local-agent")
        || label.starts_with("sdk")
        || label.starts_with("claude-")
}

/// The label Kettu's official-endpoint Claude Code processes run with: a custom user
/// label when set and not a Claude Code client label, otherwise `"kettu"`.
pub(super) fn claude_entrypoint(env: &DetectEnv) -> String {
    match env.get(ENTRYPOINT_VARIABLE) {
        Some(set) if !is_claude_code_label(set) => set.to_owned(),
        _ => KETTU_ENTRYPOINT.to_owned(),
    }
}

fn is_own_claude_entrypoint(entrypoint: Option<&str>, own: Option<&str>) -> bool {
    entrypoint == Some(KETTU_SDK_ENTRYPOINT) || (own.is_some() && entrypoint == own)
}

pub(super) fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: Opening a process for synchronize-only probing and closing immediately.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            // ERROR_ACCESS_DENIED (5) means the process exists without synchronize permission.
            return io::Error::last_os_error().raw_os_error() == Some(5);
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
        if raw_pid <= 0 {
            return false;
        }
        // SAFETY: Signal 0 only checks process existence without delivering a signal.
        if unsafe { libc::kill(raw_pid, 0) } == 0 {
            true
        } else {
            io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

/// Checks `<sessions_folder>/<pid>.json` for a live non-Kettu Claude Code process
/// currently holding `acp_session_id`.
pub(super) fn find_claude_holder_with<F>(
    sessions_folder: &Path,
    acp_session_id: &str,
    own_pids: Option<&HashSet<u32>>,
    own_entrypoint: Option<&str>,
    is_alive: F,
) -> Option<ClaudeHolder>
where
    F: Fn(u32) -> bool,
{
    if acp_session_id.is_empty() {
        return None;
    }
    let entries = fs::read_dir(sessions_folder).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(file_pid) = stem.parse::<u32>() else {
            continue;
        };
        if file_pid == 0
            || own_pids.is_some_and(|pids| pids.contains(&file_pid))
            || !is_alive(file_pid)
        {
            continue;
        }
        let Ok(Some(bytes)) = read_checked_file(&entry.path(), MAX_HOLDER_FILE_BYTES) else {
            continue;
        };
        let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if obj.get("sessionId").and_then(Value::as_str) != Some(acp_session_id) {
            continue;
        }
        let Some(pid) = obj
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
        else {
            continue;
        };
        if own_pids.is_some_and(|pids| pids.contains(&pid)) {
            continue;
        }
        let entrypoint = non_empty_str(obj.get("entrypoint"));
        if is_own_claude_entrypoint(entrypoint, own_entrypoint) {
            continue;
        }
        if pid != file_pid && !is_alive(pid) {
            continue;
        }
        return Some(ClaudeHolder {
            pid,
            entrypoint: entrypoint.map(str::to_owned),
            busy: obj.get("status").and_then(Value::as_str) == Some("busy"),
        });
    }
    None
}

pub(super) fn find_claude_holder(
    config_dir: &str,
    acp_session_id: &str,
    env: &DetectEnv,
    own_pids: Option<&HashSet<u32>>,
) -> Option<ClaudeHolder> {
    let sessions_folder = Path::new(config_dir).join("sessions");
    let own = claude_entrypoint(env);
    find_claude_holder_with(
        &sessions_folder,
        acp_session_id,
        own_pids,
        Some(&own),
        is_process_alive,
    )
}

fn canonical_claude_model(id: &str) -> String {
    let mut s = id;
    if s.ends_with(']')
        && let Some(open) = s.rfind('[')
    {
        s = &s[..open];
    }
    if s.len() > 9 {
        let split = s.len() - 9;
        let bytes = s.as_bytes();
        if bytes[split] == b'-' && bytes[split + 1..].iter().all(u8::is_ascii_digit) {
            s = &s[..split];
        }
    }
    s.to_ascii_lowercase()
}

fn positive_token_count(val: Option<&Value>) -> u64 {
    let Some(v) = val else {
        return 0;
    };
    if let Some(n) = v.as_u64() {
        return n;
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        return f as u64;
    }
    0
}

fn cache_ttl_of_usage(usage: &Map<String, Value>) -> Option<i64> {
    let split = usage.get("cache_creation")?.as_object()?;
    let tokens_5m = positive_token_count(split.get("ephemeral_5m_input_tokens"));
    let tokens_1h = positive_token_count(split.get("ephemeral_1h_input_tokens"));
    if tokens_5m == 0 && tokens_1h == 0 {
        return None;
    }
    Some(if tokens_1h > tokens_5m {
        60 * MINUTE_MS
    } else {
        5 * MINUTE_MS
    })
}

fn is_main_query_source(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str)
        .is_some_and(|s| s == "sdk" || s.starts_with("repl_main_thread"))
}

struct FoundLastRequest {
    at: Option<i64>,
    context: Option<u64>,
    fast: Option<bool>,
    ttl: Option<i64>,
    request_seen: bool,
    request_model: Option<String>,
    request_effort: Option<String>,
    mode_seen: bool,
    mode: Option<String>,
    model_id_seen: bool,
    model_id: Option<String>,
}

impl FoundLastRequest {
    fn new() -> Self {
        Self {
            at: None,
            context: None,
            fast: None,
            ttl: None,
            request_seen: false,
            request_model: None,
            request_effort: None,
            mode_seen: false,
            mode: None,
            model_id_seen: false,
            model_id: None,
        }
    }

    fn complete(&self) -> bool {
        self.at.is_some()
            && self.ttl.is_some()
            && self.request_seen
            && self.mode_seen
            && self.model_id_seen
    }

    fn model(&self) -> Option<String> {
        let requested = self.request_model.as_deref();
        let told = self.model_id.as_deref();
        match (requested, told) {
            (None, t) => t.map(str::to_owned),
            (Some(req), Some(t)) if canonical_claude_model(t) == canonical_claude_model(req) => {
                Some(t.to_owned())
            }
            (Some(req), _) => Some(req.to_owned()),
        }
    }
}

fn take_last_request_line(found: &mut FoundLastRequest, raw: &str) -> bool {
    if !raw.contains("\"assistant\"")
        && !raw.contains("\"api-request\"")
        && !raw.contains("\"permission-mode\"")
        && !raw.contains("\"model\"")
    {
        return false;
    }
    let Ok(Value::Object(line)) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    if line.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    match line.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            if let Some(usage) = line
                .get("message")
                .and_then(Value::as_object)
                .and_then(|m| m.get("usage"))
                .and_then(Value::as_object)
            {
                if found.at.is_none()
                    && let Some(at) = parse_timestamp_ms(line.get("timestamp"))
                {
                    found.at = Some(at);
                    let total_ctx = positive_token_count(usage.get("input_tokens"))
                        .saturating_add(positive_token_count(usage.get("cache_read_input_tokens")))
                        .saturating_add(positive_token_count(
                            usage.get("cache_creation_input_tokens"),
                        ));
                    found.context = (total_ctx > 0).then_some(total_ctx);
                    found.fast = match usage.get("speed").and_then(Value::as_str) {
                        Some("fast") => Some(true),
                        Some("standard") => Some(false),
                        _ => None,
                    };
                }
                if found.ttl.is_none()
                    && let Some(ttl) = cache_ttl_of_usage(usage)
                {
                    found.ttl = Some(ttl);
                }
            }
        }
        Some("api-request") if is_main_query_source(line.get("querySource")) => {
            if !found.request_seen
                && let Some(params) = line.get("params").and_then(Value::as_object)
            {
                found.request_seen = true;
                found.request_model = non_empty_str(params.get("model")).map(str::to_owned);
                found.request_effort = params
                    .get("output_config")
                    .and_then(Value::as_object)
                    .and_then(|cfg| non_empty_str(cfg.get("effort")))
                    .map(str::to_owned);
            }
        }
        Some("permission-mode") => {
            if !found.mode_seen {
                found.mode_seen = true;
                found.mode = non_empty_str(line.get("permissionMode")).map(str::to_owned);
            }
        }
        Some("attachment") => {
            if let Some(att) = line.get("attachment").and_then(Value::as_object)
                && att.get("type").and_then(Value::as_str) == Some("model")
                && !found.model_id_seen
            {
                found.model_id_seen = true;
                found.model_id = att
                    .get("identity")
                    .and_then(Value::as_object)
                    .and_then(|id| non_empty_str(id.get("modelId")))
                    .map(str::to_owned);
            }
        }
        _ => {}
    }
    found.complete()
}

fn scan_backwards<F>(path: &Path, limit: usize, mut visit: F) -> io::Result<()>
where
    F: FnMut(&[u8]) -> bool,
{
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(());
    }
    let size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    let floor = size.saturating_sub(limit);
    let mut end = size;
    let mut rest: Vec<u8> = Vec::new();

    while end > floor {
        let start = end.saturating_sub(CHUNK_SIZE).max(floor);
        let len = end - start;
        let mut chunk = vec![0u8; len];
        file.seek(SeekFrom::Start(start as u64))?;
        let mut read_total = 0;
        while read_total < len {
            let n = file.read(&mut chunk[read_total..])?;
            if n == 0 {
                break;
            }
            read_total += n;
        }
        chunk.truncate(read_total);
        if read_total == len && !rest.is_empty() {
            chunk.extend_from_slice(&rest);
        }

        let mut stop = chunk.len();
        while stop > 0 {
            let Some(nl) = chunk[..stop].iter().rposition(|&b| b == b'\n') else {
                break;
            };
            let line = &chunk[nl + 1..stop];
            if !line.is_empty() && visit(line) {
                return Ok(());
            }
            stop = nl;
        }
        rest = chunk[..stop].to_vec();
        end = start;
    }

    if floor == 0 && !rest.is_empty() {
        let _ = visit(&rest);
    }
    Ok(())
}

/// Reads the latest main-thread request metadata (timestamp, prompt cache TTL,
/// model, effort, fast mode, permission mode) backwards from a Claude Code transcript.
pub(super) fn read_last_request(file: &Path) -> Option<LastRequest> {
    let mut found = FoundLastRequest::new();
    let _ = scan_backwards(file, TAIL_LIMIT, |bytes| {
        let line = String::from_utf8_lossy(bytes);
        take_last_request_line(&mut found, line.trim_end_matches('\r'))
    });
    let at = found.at?;
    Some(LastRequest {
        at,
        ttl: found.ttl,
        model: found.model(),
        effort: found.request_effort,
        fast: found.fast,
        mode: found.mode,
        context: found.context,
    })
}

pub(super) fn cache_value_of(last: &LastRequest) -> Value {
    json!({
        "lastRequestAt": last.at,
        "ttl": last.ttl,
    })
}

pub(super) fn outside_values_of(last: &LastRequest) -> Option<Value> {
    let mut obj = Map::new();
    if let Some(ref model) = last.model {
        obj.insert("model".to_owned(), json!(model));
    }
    if let Some(ref effort) = last.effort {
        obj.insert("effort".to_owned(), json!(effort));
    }
    if let Some(fast) = last.fast {
        obj.insert("fast".to_owned(), json!(fast));
    }
    if let Some(ref mode) = last.mode {
        obj.insert("mode".to_owned(), json!(mode));
    }
    (!obj.is_empty()).then_some(Value::Object(obj))
}

fn claude_path_hash(value: &str) -> String {
    let mut hash: i32 = 0;
    for unit in value.encode_utf16() {
        hash = hash
            .wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(i32::from(unit));
    }
    let abs = u64::from(hash.unsigned_abs());
    to_base36(abs)
}

fn to_base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_else(|_| "0".to_owned())
}

fn claude_project_folder(cwd: &str) -> String {
    let name: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    if name.len() <= FOLDER_LIMIT {
        name
    } else {
        format!("{}-{}", &name[..FOLDER_LIMIT], claude_path_hash(cwd))
    }
}

fn is_safe_claude_session_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Locates a Claude Code transcript file under `<config_dir>/projects` without scanning
/// unrelated directories when the encoded project folder matches directly.
pub(super) fn find_claude_transcript(
    config_dir: &str,
    cwd: Option<&str>,
    session_id: &str,
) -> Option<PathBuf> {
    if !is_safe_claude_session_id(session_id) {
        return None;
    }
    let projects_dir = Path::new(config_dir).join("projects");
    let filename = format!("{session_id}.jsonl");
    if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let real = fs::canonicalize(raw_cwd)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| raw_cwd.to_owned());
        let nfc: String = real.nfc().collect();
        let direct = projects_dir
            .join(claude_project_folder(&nfc))
            .join(&filename);
        if fs::metadata(&direct).is_ok_and(|m| m.is_file()) {
            return Some(direct);
        }
    }
    let entries = fs::read_dir(&projects_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let candidate = path.join(&filename);
        if fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
            return Some(candidate);
        }
    }
    None
}
