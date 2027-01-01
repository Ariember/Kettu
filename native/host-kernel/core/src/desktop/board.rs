//! Native desktop session board service core.
//!
//! Ports the request validation, whitelist task projection, ANSI/control/credential
//! sanitization, subagent ownership verification, safe task log slicing, process
//! stop controls, GitHub reference lookup/projection, and AutoFix watch SQLite
//! persistence from `native/desktop/preview/live-board.ts` and its host backends.

pub mod autofix;
pub mod github;
pub mod live;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

pub use autofix::{AutoFixWatch, project_autofix_watch};
pub use github::{
    IssueInfo, PullRequestInfo, ReferenceLookup, StackInfo, is_auto_fix_eligible,
    project_issue_ref, project_pull_request_ref, project_reference_lookup, project_stack_ref,
};

pub const MAX_TASK_ID_CHARS: usize = 160;
pub const MAX_TASKS: usize = 256;
pub const MAX_TITLE_CHARS: usize = 180;
pub const MAX_COMMAND_CHARS: usize = 512;
pub const MAX_SUMMARY_CHARS: usize = 240;
pub const MAX_OUTPUT_CHARS: usize = 16_384;
pub const DEFAULT_LOG_BYTES: usize = 16 * 1024;
pub const MIN_LOG_BYTES: usize = 1024;
pub const MAX_LOG_BYTES: usize = 32 * 1024;
pub const MAX_OFFSET_BYTES: u64 = 1_000_000_000;
pub const MAX_GITHUB_URLS: usize = 64;

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;
const MAX_SESSIONS_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_RUNNING_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SUBAGENT_DEPTH: usize = 8;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;

const LIST_KEYS: &[&str] = &["action"];
const OUTPUT_KEYS: &[&str] = &["action", "taskId", "beforeOffset", "maxBytes"];
const STOP_KEYS: &[&str] = &["action", "taskId", "confirmed"];
const CANCEL_SUBAGENT_KEYS: &[&str] = &["action", "sessionId"];
const GITHUB_SYNC_KEYS: &[&str] = &["action", "urls", "fresh"];
const AUTOFIX_TOGGLE_KEYS: &[&str] = &["action", "url", "enabled"];
const AUTOFIX_RETRY_KEYS: &[&str] = &["action", "url"];

const DEFAULT_AGY_APP_DATA_DIR: &str = "antigravity-cli";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHubRefKind {
    Pull,
    Issues,
    Stack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedGitHubRefUrl {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub kind: GitHubRefKind,
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardRequest {
    List,
    Output {
        task_id: String,
        before_offset: Option<u64>,
        max_bytes: usize,
    },
    Stop {
        task_id: String,
    },
    CancelSubagent {
        session_id: String,
    },
    GitHubSync {
        urls: Vec<ParsedGitHubRefUrl>,
        fresh: bool,
    },
    AutoFixToggle {
        url: ParsedGitHubRefUrl,
        enabled: bool,
    },
    AutoFixRetry {
        url: ParsedGitHubRefUrl,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub project_path: Option<String>,
    pub origin: String,
    pub bot: Option<Value>,
    pub parent_id: Option<String>,
    pub archived: bool,
    pub agent_id: String,
    pub acp_session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskLogSlice {
    pub output: String,
    pub start_offset: u64,
    pub end_offset: u64,
    pub total_bytes: u64,
    pub has_earlier: bool,
}

pub fn parse_row_id(id: usize) -> Result<u32, &'static str> {
    u32::try_from(id).map_err(|_| "invalid_session_id")
}

pub fn parse_task_id(value: Option<&Value>) -> Result<String, &'static str> {
    let Some(Value::String(s)) = value else {
        return Err("invalid_entry");
    };
    if s.is_empty()
        || s.encode_utf16().count() > MAX_TASK_ID_CHARS
        || s.trim().is_empty()
        || s.chars().any(char::is_control)
    {
        return Err("invalid_entry");
    }
    Ok(s.clone())
}

pub fn parse_github_ref_url_str(raw: &str) -> Result<ParsedGitHubRefUrl, &'static str> {
    if raw.encode_utf16().count() > 512 {
        return Err("invalid_request");
    }
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://github.com/")
        .ok_or("invalid_request")?;
    let mut parts = rest.split('/');
    let owner = parts.next().ok_or("invalid_request")?;
    let repo = parts.next().ok_or("invalid_request")?;
    let kind_str = parts.next().ok_or("invalid_request")?;
    let num_str = parts.next().ok_or("invalid_request")?;
    if parts.next().is_some() {
        return Err("invalid_request");
    }
    if !is_github_segment(owner) || !is_github_segment(repo) {
        return Err("invalid_request");
    }
    let kind = match kind_str {
        "pull" => GitHubRefKind::Pull,
        "issues" => GitHubRefKind::Issues,
        "stack" => GitHubRefKind::Stack,
        _ => return Err("invalid_request"),
    };
    let num_bytes = num_str.as_bytes();
    if num_bytes.is_empty()
        || !(b'1'..=b'9').contains(&num_bytes[0])
        || !num_bytes.iter().all(u8::is_ascii_digit)
    {
        return Err("invalid_request");
    }
    let number = num_str
        .parse::<u64>()
        .ok()
        .filter(|&n| n >= 1 && n <= MAX_SAFE_INT)
        .ok_or("invalid_request")?;
    Ok(ParsedGitHubRefUrl {
        url: trimmed.to_owned(),
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        kind,
        number,
    })
}

fn parse_github_ref_url(value: Option<&Value>) -> Result<ParsedGitHubRefUrl, &'static str> {
    let Some(Value::String(raw)) = value else {
        return Err("invalid_request");
    };
    parse_github_ref_url_str(raw)
}

fn is_github_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_strict_u64(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&n| n <= MAX_SAFE_INT)
}

pub fn parse_request(data: &Value) -> Result<BoardRequest, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    match obj.get("action").and_then(Value::as_str) {
        Some("list") => {
            check_allowed_keys(obj, LIST_KEYS)?;
            Ok(BoardRequest::List)
        }
        Some("output") => {
            check_allowed_keys(obj, OUTPUT_KEYS)?;
            let task_id = parse_task_id(obj.get("taskId"))?;
            let before_offset = match obj.get("beforeOffset") {
                None => None,
                Some(raw) => {
                    let offset = parse_strict_u64(raw).ok_or("invalid_request")?;
                    if offset == 0 || offset > MAX_OFFSET_BYTES {
                        return Err("invalid_request");
                    }
                    Some(offset)
                }
            };
            let max_bytes = match obj.get("maxBytes") {
                None => DEFAULT_LOG_BYTES,
                Some(raw) => {
                    let n = parse_strict_u64(raw).ok_or("invalid_request")?;
                    if n < MIN_LOG_BYTES as u64 || n > MAX_LOG_BYTES as u64 {
                        return Err("invalid_request");
                    }
                    n as usize
                }
            };
            Ok(BoardRequest::Output {
                task_id,
                before_offset,
                max_bytes,
            })
        }
        Some("stop") => {
            check_allowed_keys(obj, STOP_KEYS)?;
            let task_id = parse_task_id(obj.get("taskId"))?;
            if let Some(confirmed) = obj.get("confirmed") {
                let Some(val) = confirmed.as_bool() else {
                    return Err("invalid_request");
                };
                if !val {
                    return Err("operation_restricted");
                }
            }
            Ok(BoardRequest::Stop { task_id })
        }
        Some("cancelSubagent") => {
            check_allowed_keys(obj, CANCEL_SUBAGENT_KEYS)?;
            let session_id = parse_task_id(obj.get("sessionId"))?;
            Ok(BoardRequest::CancelSubagent { session_id })
        }
        Some("githubSync") => {
            check_allowed_keys(obj, GITHUB_SYNC_KEYS)?;
            let raw_urls = obj
                .get("urls")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if raw_urls.len() > MAX_GITHUB_URLS {
                return Err("invalid_request");
            }
            let mut seen = HashSet::with_capacity(raw_urls.len());
            let mut urls = Vec::with_capacity(raw_urls.len());
            for item in raw_urls {
                let parsed = parse_github_ref_url(Some(item))?;
                if seen.insert(parsed.url.clone()) {
                    urls.push(parsed);
                }
            }
            let fresh = match obj.get("fresh") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("invalid_request"),
            };
            Ok(BoardRequest::GitHubSync { urls, fresh })
        }
        Some("autofixToggle") => {
            check_allowed_keys(obj, AUTOFIX_TOGGLE_KEYS)?;
            let url = parse_github_ref_url(obj.get("url"))?;
            let enabled = obj
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            Ok(BoardRequest::AutoFixToggle { url, enabled })
        }
        Some("autofixRetry") => {
            check_allowed_keys(obj, AUTOFIX_RETRY_KEYS)?;
            let url = parse_github_ref_url(obj.get("url"))?;
            Ok(BoardRequest::AutoFixRetry { url })
        }
        _ => Err("unsupported_op"),
    }
}

/// Strips ANSI CSI/OSC/ESC sequences without corrupting multi-byte UTF-8.
pub fn strip_ansi_sequences(text: &str) -> String {
    if !text.contains('\x1b') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

fn credential_patterns() -> &'static [(Regex, &'static str)] {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?i)\b(Authorization\s*:\s*(?:Bearer|Basic)\s+)\S+").unwrap(),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(r"\b(Bearer\s+)[A-Za-z0-9._~+/=-]{12,}").unwrap(),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(
                    r#"(?i)((?:[A-Z0-9_]*?(?:API_KEY|ACCESS_TOKEN|AUTH_TOKEN|REFRESH_TOKEN|SECRET_KEY|CLIENT_SECRET|PRIVATE_KEY|PASSWORD|PASSWD|TOKEN))\s*[=:]\s*)(?:"[^"]*"|'[^']*'|[^\s;,]+)"#,
                )
                .unwrap(),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(
                    r#"(?i)(--(?:token|api-key|apikey|password|passwd|secret|auth)\s*(?:=|\s)\s*)(?:"[^"]*"|'[^']*'|[^\s]+)"#,
                )
                .unwrap(),
                "${1}[REDACTED]",
            ),
            (
                Regex::new(r"(?i)(https?://[^/\s:@]+:)[^/\s@]+(@)").unwrap(),
                "${1}[REDACTED]${2}",
            ),
            (
                Regex::new(
                    r"\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b",
                )
                .unwrap(),
                "[REDACTED]",
            ),
            (
                Regex::new(r"\b(?:AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,})\b").unwrap(),
                "[REDACTED]",
            ),
            (
                Regex::new(
                    r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
                )
                .unwrap(),
                "[REDACTED]",
            ),
        ]
    })
}

fn redact_credentials(text: &str) -> String {
    let mut clean = text.to_owned();
    for (pattern, replacement) in credential_patterns() {
        clean = pattern.replace_all(&clean, *replacement).into_owned();
    }
    clean
}

/// Sanitizes board task text/output by stripping ANSI sequences and control
/// characters, redacting credentials, and bounding output length.
pub fn sanitize_board_text(text: &str, multiline: bool, max_chars: usize) -> String {
    let no_ansi = strip_ansi_sequences(text);
    let normalized = normalize_line_endings(&no_ansi);
    let filtered = if multiline {
        normalized
            .chars()
            .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
            .collect::<String>()
    } else {
        let spaced = normalized
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>();
        spaced.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let clean = redact_credentials(&filtered);
    let count = clean.chars().count();
    if count <= max_chars {
        return clean;
    }
    if multiline {
        // Keep the tail when clipping multiline output so latest log lines survive.
        let tail: String = clean.chars().skip(count - max_chars).collect();
        format!("\u{2026}{tail}")
    } else {
        let head: String = clean.chars().take(max_chars).collect();
        format!("{}\u{2026}", head.trim_end())
    }
}

pub fn sanitize_autofix_summary(text: Option<&str>, max_length: usize) -> Option<String> {
    let raw = text?;
    let no_ansi = strip_ansi_sequences(raw);
    let spaced = no_ansi
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = redact_credentials(&collapsed);
    if normalized.is_empty() {
        return None;
    }
    let count = normalized.chars().count();
    if count <= max_length {
        return Some(normalized);
    }
    let head: String = normalized
        .chars()
        .take(max_length.saturating_sub(3))
        .collect();
    Some(format!("{}...", head.trim_end()))
}

pub fn with_truncated_marker(output: &str, locale: &str) -> String {
    let marker = if locale.to_ascii_lowercase().starts_with("zh") {
        "\u{2026}\u{ff08}\u{66f4}\u{65e9}\u{8f93}\u{51fa}\u{5df2}\u{88ab}\u{5e95}\u{5c42}\u{622a}\u{65ad}\u{ff0c}\u{65e0}\u{6cd5}\u{7ee7}\u{7eed}\u{52a0}\u{8f7d}\u{ff09}"
    } else {
        "\u{2026} (earlier output truncated; cannot load further)"
    };
    if output.is_empty() {
        return marker.to_owned();
    }
    let prefix = format!("{marker}\n");
    let budget = MAX_OUTPUT_CHARS.saturating_sub(prefix.chars().count());
    let count = output.chars().count();
    if count > budget {
        let tail: String = output.chars().skip(count - budget).collect();
        format!("{prefix}{tail}")
    } else {
        format!("{prefix}{output}")
    }
}

fn normalize_line_endings(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

pub fn is_read_only_bot_work(origin: Option<&str>, bot: Option<&Value>) -> bool {
    origin == Some("bot_work")
        && bot
            .and_then(|b| b.get("visibility"))
            .and_then(Value::as_str)
            != Some("project")
}

pub fn background_task_stop_capability(task: &Value) -> &'static str {
    if let Some(cap) = task.get("stopCapability") {
        return match cap.as_str() {
            Some("native") => "native",
            Some("process_tree") => "process_tree",
            Some("ask_agent") => "ask_agent",
            _ => "none",
        };
    }
    if task.get("entryId").is_none() {
        "native"
    } else {
        "none"
    }
}

pub fn background_task_output_readable(task: &Value) -> bool {
    if task.get("kind").and_then(Value::as_str) == Some("workflow") {
        return false;
    }
    if let Some(val) = task.get("outputReadable") {
        return val.as_bool() == Some(true);
    }
    task.get("entryId").is_none()
}

pub fn is_output_allowed(task: &Value) -> bool {
    background_task_output_readable(task) && task.get("schedule").is_none_or(Value::is_null)
}

pub fn default_cancel_task_prompt(task: &Value) -> String {
    let raw_title = task
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            task.get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("background task");
    let sanitized_title = sanitize_board_text(raw_title, false, MAX_TITLE_CHARS);
    let title = if sanitized_title.is_empty() {
        "background task".to_owned()
    } else {
        sanitized_title
    };
    let command = task
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|c| sanitize_board_text(c, false, MAX_COMMAND_CHARS))
        .filter(|c| !c.is_empty() && c != &title);
    match command {
        Some(cmd) => format!("Please cancel the scheduled background task \"{title}\" ({cmd})."),
        None => format!("Please cancel the scheduled background task \"{title}\"."),
    }
}

fn safe_timestamp(value: Option<&Value>) -> u64 {
    value.and_then(parse_strict_u64).unwrap_or(0)
}

fn project_schedule(schedule: Option<&Value>) -> Option<Value> {
    let obj = schedule?.as_object()?;
    let mode = match obj.get("mode").and_then(Value::as_str)? {
        m @ ("timer" | "cron" | "timeout") => m,
        _ => return None,
    };
    let mut out = Map::new();
    out.insert("mode".to_owned(), Value::String(mode.to_owned()));
    if let Some(fire_at) = obj.get("fireAt").and_then(parse_strict_u64) {
        out.insert("fireAt".to_owned(), Value::from(fire_at));
    }
    if let Some(dur) = obj.get("durationSeconds").and_then(Value::as_f64)
        && dur.is_finite()
        && dur >= 0.0
    {
        out.insert(
            "durationSeconds".to_owned(),
            Value::from(dur.round() as u64),
        );
    }
    if let Some(cron) = obj
        .get("cron")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let sanitized = sanitize_board_text(cron, false, 80);
        if !sanitized.is_empty() {
            out.insert("cron".to_owned(), Value::String(sanitized));
        }
    }
    Some(Value::Object(out))
}

fn task_kind_of(task: &Value) -> &'static str {
    match task
        .get("schedule")
        .and_then(|s| s.get("mode"))
        .and_then(Value::as_str)
    {
        Some("timer") => return "timer",
        Some("cron") => return "cron",
        _ => {}
    }
    match task.get("kind").and_then(Value::as_str) {
        Some("shell") => "shell",
        Some("monitor") => "monitor",
        Some("workflow") => "workflow",
        _ => "other",
    }
}

pub fn project_background_tasks(
    session_id: &str,
    raw_tasks: &[Value],
    read_only: bool,
    archived: bool,
) -> Value {
    let write_restricted = read_only || archived;
    let mut seen = HashSet::new();
    let mut valid: Vec<(bool, u64, u64, Value)> = Vec::new();

    for item in raw_tasks {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty()
            || id.encode_utf16().count() > MAX_TASK_ID_CHARS
            || id.chars().any(char::is_control)
            || !seen.insert(id.to_owned())
        {
            continue;
        }
        let Some(status) = obj.get("status").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(status, "running" | "completed" | "failed" | "stopped") {
            continue;
        }

        let raw_cap = background_task_stop_capability(item);
        let cap = if write_restricted || status != "running" {
            "none"
        } else {
            raw_cap
        };
        let output_readable = is_output_allowed(item);

        let raw_title = obj
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| obj.get("command").and_then(Value::as_str))
            .unwrap_or(id);
        let title = sanitize_board_text(raw_title, false, MAX_TITLE_CHARS);
        let title = if title.is_empty() {
            id.to_owned()
        } else {
            title
        };

        let command = obj
            .get("command")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|c| sanitize_board_text(c, false, MAX_COMMAND_CHARS))
            .filter(|c| !c.is_empty());

        let summary = obj
            .get("summary")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|s| sanitize_board_text(s, false, MAX_SUMMARY_CHARS))
            .filter(|s| !s.is_empty());

        let entry_anchor = obj
            .get("entryId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|entry_id| super::history::message_anchor(session_id, entry_id));

        let started_at = safe_timestamp(obj.get("startedAt"));
        let ended_at = match obj.get("endedAt") {
            Some(Value::Null) => None,
            other => Some(safe_timestamp(other)),
        };
        let schedule = project_schedule(obj.get("schedule"));

        let mut wire = Map::new();
        wire.insert("id".to_owned(), Value::String(id.to_owned()));
        wire.insert(
            "kind".to_owned(),
            Value::String(task_kind_of(item).to_owned()),
        );
        wire.insert("title".to_owned(), Value::String(title));
        if let Some(cmd) = command {
            wire.insert("command".to_owned(), Value::String(cmd));
        }
        wire.insert("status".to_owned(), Value::String(status.to_owned()));
        wire.insert("startedAt".to_owned(), Value::from(started_at));
        wire.insert(
            "endedAt".to_owned(),
            ended_at.map_or(Value::Null, Value::from),
        );
        wire.insert(
            "summary".to_owned(),
            summary.map_or(Value::Null, Value::String),
        );
        if let Some(anchor) = entry_anchor {
            wire.insert("entryAnchor".to_owned(), Value::String(anchor));
        }
        wire.insert("stopCapability".to_owned(), Value::String(cap.to_owned()));
        wire.insert("outputReadable".to_owned(), Value::Bool(output_readable));
        if obj.get("daemon") == Some(&Value::Bool(true)) {
            wire.insert("daemon".to_owned(), Value::Bool(true));
        }
        if let Some(sched) = schedule {
            wire.insert("schedule".to_owned(), sched);
        }

        let is_running = status == "running";
        let sort_ts = if is_running {
            started_at
        } else {
            ended_at.unwrap_or(started_at)
        };
        valid.push((is_running, sort_ts, started_at, Value::Object(wire)));
    }

    valid.sort_by(|a, b| {
        let a_live = if a.0 { 0u8 } else { 1u8 };
        let b_live = if b.0 { 0u8 } else { 1u8 };
        a_live.cmp(&b_live).then_with(|| b.1.cmp(&a.1))
    });

    let total_tasks = valid.len();
    let truncated = total_tasks > MAX_TASKS;
    let tasks: Vec<Value> = valid
        .into_iter()
        .take(MAX_TASKS)
        .map(|(_, _, _, v)| v)
        .collect();

    json!({
        "action": "list",
        "tasks": tasks,
        "totalTasks": total_tasks,
        "truncated": truncated,
    })
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(crate) fn same_profile_path(a: &str, b: &str) -> bool {
    let normalize = |raw: &str| {
        let trimmed = raw.trim_end_matches(['/', '\\']);
        let body = if trimmed.is_empty() { raw } else { trimmed };
        if cfg!(windows) {
            body.replace('\\', "/").to_lowercase()
        } else {
            body.to_owned()
        }
    };
    normalize(a) == normalize(b)
}

fn read_safe_profile_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) =
        super::catalog::probe_rel_entry(profile, segments).map_err(|_| "request_failed")?
    else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes {
        return Err("request_failed");
    }
    let mut file = open_safe_regular_file(&path)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "request_failed")?;
    if bytes.len() as u64 > max_bytes {
        return Err("request_failed");
    }
    let parsed = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
    Ok(Some(parsed))
}

fn open_safe_regular_file(path: &Path) -> Result<File, &'static str> {
    let lstat = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if is_symlink_or_reparse(&lstat) || !lstat.is_file() {
        return Err("operation_restricted");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| "request_failed")?;
    let fstat = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&fstat) || !fstat.is_file() {
        return Err("operation_restricted");
    }
    Ok(file)
}

pub fn load_session_info(
    profile: &Path,
    session_id: &str,
) -> Result<Option<SessionInfo>, &'static str> {
    let Some(raw) = read_safe_profile_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok(None);
    };
    let sessions = raw
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    for entry in sessions {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("id").and_then(Value::as_str) != Some(session_id) {
            continue;
        }
        return Ok(Some(SessionInfo {
            id: session_id.to_owned(),
            project_path: obj
                .get("projectPath")
                .and_then(Value::as_str)
                .map(str::to_owned),
            origin: obj
                .get("origin")
                .and_then(Value::as_str)
                .unwrap_or("user")
                .to_owned(),
            bot: obj.get("bot").filter(|v| v.is_object()).cloned(),
            parent_id: obj
                .get("parentId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            archived: obj.get("archivedAt").is_some_and(|v| !v.is_null()),
            agent_id: obj
                .get("agentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            acp_session_id: obj
                .get("acpSessionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        }));
    }
    Ok(None)
}

/// Walks parent pointers up to `MAX_SUBAGENT_DEPTH` (8) with cycle detection
/// and archived-child rejection, matching `live-board.ts::verifySubagentOwnership`.
pub fn verify_subagent_ownership(
    profile: &Path,
    parent_session_id: &str,
    target_session_id: &str,
) -> Result<bool, &'static str> {
    if target_session_id == parent_session_id {
        return Ok(false);
    }
    let Some(raw) = read_safe_profile_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let sessions = raw
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let mut index: HashMap<&str, (Option<&str>, bool)> = HashMap::with_capacity(sessions.len());
    for entry in sessions {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let parent = obj.get("parentId").and_then(Value::as_str);
        let archived = obj.get("archivedAt").is_some_and(|v| !v.is_null());
        index.insert(id, (parent, archived));
    }

    let mut visited = HashSet::new();
    let mut cursor = Some(target_session_id);
    for depth in 0..MAX_SUBAGENT_DEPTH {
        let Some(current) = cursor else {
            break;
        };
        if !visited.insert(current) {
            return Ok(false);
        }
        let Some(&(parent, archived)) = index.get(current) else {
            return Ok(false);
        };
        if depth == 0 && archived {
            return Ok(false);
        }
        if parent == Some(parent_session_id) {
            return Ok(true);
        }
        cursor = parent;
    }
    Ok(false)
}

pub fn is_session_running_in_profile(
    profile: &Path,
    session_id: &str,
) -> Result<bool, &'static str> {
    let Some(raw) = read_safe_profile_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_RUNNING_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    if let Some(arr) = raw.get("sessions").and_then(Value::as_array) {
        return Ok(arr.iter().any(|entry| {
            entry.as_str() == Some(session_id)
                || entry.get("id").and_then(Value::as_str) == Some(session_id)
                || entry.get("sessionId").and_then(Value::as_str) == Some(session_id)
        }));
    }
    if let Some(map) = raw.get("sessions").and_then(Value::as_object) {
        return Ok(map.contains_key(session_id));
    }
    Ok(false)
}

pub fn load_stored_session_view(
    profile: &Path,
    session_id: &str,
) -> Result<Option<Value>, &'static str> {
    let Some((db_path, meta)) = super::catalog::probe_rel_entry(profile, &["state", "threads.db"])
        .map_err(|_| "request_failed")?
    else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    let conn = super::read_database(&db_path).map_err(|err| match err {
        "operation_restricted" => "operation_restricted",
        _ => "request_failed",
    })?;
    let _ = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS));
    let raw_json: Option<String> = conn
        .query_row(
            "SELECT session_json FROM threads WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some(raw_json) = raw_json else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&raw_json).map_err(|_| "request_failed")?;
    Ok(parsed.is_object().then_some(parsed))
}

fn decode_aligned_utf8(bytes: &[u8], raw_start: u64) -> (String, u64) {
    let mut trim = 0usize;
    if raw_start > 0 {
        while trim < bytes.len() && trim < 3 && (bytes[trim] & 0xc0) == 0x80 {
            trim += 1;
        }
    }
    let sliced = &bytes[trim..];
    let text = normalize_line_endings(&String::from_utf8_lossy(sliced));
    (text, raw_start + trim as u64)
}

/// Slices in-memory task output text by byte offset with UTF-8 boundary alignment.
pub fn slice_text_as_task_log(
    full_text: &str,
    before_offset: Option<u64>,
    max_bytes: usize,
    truncated_prefix: bool,
) -> TaskLogSlice {
    let normalized = normalize_line_endings(full_text);
    let bytes = normalized.as_bytes();
    let total_bytes = bytes.len() as u64;
    let clamped = max_bytes.clamp(MIN_LOG_BYTES, MAX_LOG_BYTES) as u64;
    let end_offset = before_offset.map_or(total_bytes, |b| b.min(total_bytes));
    let raw_start = end_offset.saturating_sub(clamped);
    let chunk = &bytes[raw_start as usize..end_offset as usize];
    let (output, start_offset) = decode_aligned_utf8(chunk, raw_start);
    TaskLogSlice {
        output,
        start_offset,
        end_offset,
        total_bytes,
        has_earlier: start_offset > 0 || truncated_prefix,
    }
}

/// Reads a bounded byte-offset slice from a validated regular task log file.
/// Missing files return an empty slice (matching `agy-task-log.ts::readFileLogSlice`).
pub fn read_file_log_slice(
    file_path: &Path,
    before_offset: Option<u64>,
    max_bytes: usize,
) -> Result<TaskLogSlice, &'static str> {
    let mut file = match open_safe_regular_file(file_path) {
        Ok(f) => f,
        Err("not_found") => {
            return Ok(TaskLogSlice {
                output: String::new(),
                start_offset: 0,
                end_offset: 0,
                total_bytes: 0,
                has_earlier: false,
            });
        }
        Err(e) => return Err(e),
    };
    let meta = file.metadata().map_err(|_| "request_failed")?;
    let total_bytes = meta.len();
    if total_bytes == 0 {
        return Ok(TaskLogSlice {
            output: String::new(),
            start_offset: 0,
            end_offset: 0,
            total_bytes: 0,
            has_earlier: false,
        });
    }
    let clamped = max_bytes.clamp(MIN_LOG_BYTES, MAX_LOG_BYTES) as u64;
    let end_offset = before_offset.map_or(total_bytes, |b| b.min(total_bytes));
    let raw_start = end_offset.saturating_sub(clamped);
    let len = end_offset.saturating_sub(raw_start) as usize;
    if len == 0 {
        return Ok(TaskLogSlice {
            output: String::new(),
            start_offset: raw_start,
            end_offset,
            total_bytes,
            has_earlier: raw_start > 0,
        });
    }
    file.seek(SeekFrom::Start(raw_start))
        .map_err(|_| "request_failed")?;
    let mut buf = vec![0u8; len];
    let mut read_total = 0usize;
    while read_total < len {
        let n = file
            .read(&mut buf[read_total..])
            .map_err(|_| "request_failed")?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    let (output, start_offset) = decode_aligned_utf8(&buf, raw_start);
    Ok(TaskLogSlice {
        output,
        start_offset,
        end_offset: raw_start + read_total as u64,
        total_bytes,
        has_earlier: start_offset > 0,
    })
}

pub fn validate_task_log_slice(
    slice: &TaskLogSlice,
    before_offset: Option<u64>,
) -> Result<(), &'static str> {
    if slice.start_offset > slice.end_offset || slice.end_offset > slice.total_bytes {
        return Err("request_failed");
    }
    if before_offset.is_some_and(|b| slice.end_offset > b) {
        return Err("request_failed");
    }
    Ok(())
}

fn is_safe_agy_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_safe_agy_app_data_dir(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_safe_task_log_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("task-")
        .and_then(|s| s.strip_suffix(".log"))
    else {
        return false;
    };
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn agy_tasks_dir(acp_session_id: &str, home: &Path, app_data_dir: &str) -> Option<PathBuf> {
    if !is_safe_agy_id(acp_session_id) || !home.is_absolute() {
        return None;
    }
    let dir = if is_safe_agy_app_data_dir(app_data_dir) {
        app_data_dir
    } else {
        DEFAULT_AGY_APP_DATA_DIR
    };
    Some(
        home.join(".gemini")
            .join(dir)
            .join("brain")
            .join(acp_session_id)
            .join(".system_generated")
            .join("tasks"),
    )
}

/// Ensures `candidate` resides directly inside the session's
/// `.system_generated/tasks/task-*.log` directory with no traversal.
pub fn resolve_safe_agy_task_log_file(
    candidate: &Path,
    acp_session_id: &str,
    home: &Path,
    app_data_dir: &str,
) -> Option<PathBuf> {
    let dir = agy_tasks_dir(acp_session_id, home, app_data_dir)?;
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return None;
    }
    let rel = candidate.strip_prefix(&dir).ok()?;
    let mut comps = rel.components();
    let Component::Normal(file_name) = comps.next()? else {
        return None;
    };
    if comps.next().is_some() {
        return None;
    }
    let name = file_name.to_str()?;
    if !is_safe_task_log_name(name) {
        return None;
    }
    Some(dir.join(name))
}

pub fn agy_task_log_file_from_task_id(
    task_id: &str,
    acp_session_id: &str,
    home: &Path,
    app_data_dir: &str,
) -> Option<PathBuf> {
    let trimmed = task_id.trim();
    let short_id = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if short_id.is_empty() {
        return None;
    }
    let dir = agy_tasks_dir(acp_session_id, home, app_data_dir)?;
    let candidate = dir.join(format!("{short_id}.log"));
    resolve_safe_agy_task_log_file(&candidate, acp_session_id, home, app_data_dir)
}
