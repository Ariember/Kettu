//! Domain parsing, normalization, pagination, and credential-free wire
//! projection for `bots.list`.
//!
//! Mirrors `src/shared/bots.ts`, `src/shared/bot-grants.ts`,
//! `src/shared/bot-paging.ts`, `src/shared/bot-tools.ts`,
//! `src/agent-host/bots/storage.ts`, `src/agent-host/bots/request-ledger.ts`,
//! `native/desktop/preview/live-bots.ts`, and `native/desktop/preview/live-bot-avatar.ts`.

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use regex::Regex;
use serde_json::{Map, Value, json};

pub(crate) const MAX_LIST_BOTS: usize = 200;
pub(crate) const MAX_LIST_REQUESTS: usize = 300;

const BOT_LIMITS_VERSION: i64 = 2;
const BOT_GRANTS_VERSION: i64 = 1;
const BOT_NAME_CHARS: usize = 60;
const BOT_DESCRIPTION_CHARS: usize = 240;
const BOT_ROLE_CHARS: usize = 20_000;
const BOT_CHAT_TITLE_CHARS: usize = 120;
const BOT_HANDOFF_TITLE_CHARS: usize = 120;
const BOT_MAX_GRANTS: usize = 200;
const BOT_MAX_PRIVATE_EXCEPTIONS: usize = 50;
const BOT_MAX_TOOLS: usize = 200;
const BOT_MAX_CONCURRENT_MIN: i64 = 1;
const BOT_MAX_CONCURRENT_MAX: i64 = 20;
const BOT_MAX_DAILY_MIN: i64 = 1;
const BOT_MAX_DAILY_MAX: i64 = 500;
const BOT_MAX_ROUNDS_MIN: i64 = 1;
const BOT_MAX_ROUNDS_MAX: i64 = 50;
const BOT_INACTIVITY_LIMIT_MIN: i64 = 1;
const BOT_INACTIVITY_LIMIT_MAX: i64 = 240;
const BOT_IDLE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const BOT_HANDOFF_VIEW_DAYS_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const BOT_HANDOFF_VIEW_MAX: usize = 100;
const BOT_VIEW_OPEN_CHATS: usize = 50;
const BOT_VIEW_ARCHIVED_CHATS: usize = 20;
const BOT_LIST_REQUESTS: usize = 60;
const BOT_LIST_DAY_REQUESTS: usize = 500;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

const MAX_PROJECT_GRANTS: usize = 100;
const MAX_FOLDER_GRANTS: usize = 100;
const MAX_COMPUTER_GRANTS: usize = 32;
const MAX_SSH_GRANTS: usize = 100;
const MAX_MCP_TOOL_GRANTS: usize = 100;
const CLIENT_SUMMARY_PREVIEW_CHARS: usize = 1024;
const CLIENT_ERROR_PREVIEW_CHARS: usize = 1024;
const MAX_SUMMARY_CHARS: usize = 400;

const TIME_LIMITS: &[i64] = &[15, 30, 60, 120, 240];

const BOT_AVATAR_PALETTES: &[&str] = &[
    "fox", "slate", "sage", "indigo", "amber", "rose", "cyan", "plum",
];

const EXTERNAL_COLORS: &[&str] = &["teal", "violet", "amber", "rose", "green", "slate"];

const BOT_AVATAR_PRESETS: &[&str] = &[
    "whale", "fox", "elephant", "penguin", "rabbit", "bear", "owl", "lion", "turtle", "snail",
    "bat", "lamb",
];

const BOT_AVATAR_STATES: &[&str] = &["idle", "working", "needs", "paused", "done"];

static USAGE_LIMIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)usage limit|rate limit|quota|too many requests|\b429\b|billing|credit balance|limit has been reached").unwrap()
});
static WORKTREE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)git worktree|worktree|branch .* already|already checked out").unwrap()
});
static AUTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)unauthorized|invalid api key|authentication|bearer|invalid[\s_-]?token|expired[\s_-]?token|not logged in|sign in|login required|\b401\b|\b403\b|permission denied|access denied").unwrap()
});
static API_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)badrequesterror|openaiexception|anthropicerror|apierror|econnrefused|etimedout|enotfound|network error|fetch failed|status code 5\d\d|\b50[0234]\b|bad request|invalid_request_error").unwrap()
});
static TIMEOUT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)timed?\s*out|timeout|deadline exceeded").unwrap());
static SESSION_LOST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)work session no longer exists|work session closed before finishing|before its work session started|session not found").unwrap()
});

// ---------------------------------------------------------------------------
// Validation primitives
// ---------------------------------------------------------------------------

pub(crate) fn is_bot_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("bot-") else {
        return false;
    };
    (6..=24).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub(crate) fn is_bot_handle(value: &str) -> bool {
    if value.is_empty() || value.len() > 32 {
        return false;
    }
    let bytes = value.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub(crate) fn is_valid_memory_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 || value.eq_ignore_ascii_case("memory") {
        return false;
    }
    let bytes = value.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_real_agent(agent_id: &str) -> bool {
    is_agent_id(agent_id) && harness_of(agent_id) != "fake-agent"
}

fn is_grant_level(value: &str) -> bool {
    matches!(value, "read" | "write" | "commands" | "full")
}

fn upgrade_grant_level(level: &str) -> &'static str {
    if level == "read" { "read" } else { "full" }
}

fn grant_level_rank(level: &str) -> u8 {
    match level {
        "read" => 0,
        "write" => 1,
        "commands" => 2,
        "full" => 3,
        _ => 0,
    }
}

fn is_mcp_identifier(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '*' | '?' | ',' | ';'))
}

pub(crate) fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn slice_utf16(value: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn clip_client_text(text: &str, max_units: usize) -> String {
    if utf16_len(text) <= max_units {
        return text.to_owned();
    }
    let mut s = slice_utf16(text, max_units.saturating_sub(1));
    s.push('…');
    s
}

pub(crate) fn clean_single_line(value: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(value.len().min(max_units));
    let mut prev_ws = false;
    for ch in value.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else if ch.is_control() {
            prev_ws = false;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    slice_utf16(out.trim(), max_units)
}

fn clean_multiline(value: &str, max_units: usize) -> String {
    let normalized = value.replace("\r\n", "\n");
    let mut out = String::new();
    let mut units = 0usize;
    for ch in normalized.chars() {
        let code = ch as u32;
        let forbidden = code <= 0x08
            || code == 0x0b
            || code == 0x0c
            || (0x0e..=0x1f).contains(&code)
            || (0x7f..=0x9f).contains(&code);
        if forbidden {
            continue;
        }
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

pub(crate) fn folder_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path.to_owned();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => {
            let tail = &trimmed[idx + 1..];
            if tail.is_empty() {
                trimmed.to_owned()
            } else {
                tail.to_owned()
            }
        }
        None => trimmed.to_owned(),
    }
}

fn is_role_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_safe_avatar_file(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_valid_avatar_pack_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 48 {
        return false;
    }
    let b = value.as_bytes();
    b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'-')
}

fn is_valid_avatar_pack_avatar_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 48 {
        return false;
    }
    let b = value.as_bytes();
    b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn map_avatar_preset(raw: &str) -> Option<&'static str> {
    if let Some(&p) = BOT_AVATAR_PRESETS.iter().find(|&&p| p == raw) {
        return Some(p);
    }
    match raw {
        "architect" => Some("fox"),
        "sentinel" => Some("penguin"),
        "scribe" => Some("bear"),
        "courier" => Some("rabbit"),
        "compass" => Some("lion"),
        "anvil" => Some("elephant"),
        "spark" => Some("whale"),
        _ => None,
    }
}

fn finite_non_neg_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return (i >= 0 && i <= 9_007_199_254_740_991).then_some(i);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f >= 0.0 && f <= 9_007_199_254_740_991.0 {
        Some(f.trunc() as i64)
    } else {
        None
    }
}

fn finite_pos_i64(val: Option<&Value>) -> Option<i64> {
    finite_non_neg_i64(val).filter(|&n| n > 0)
}

fn exact_safe_int(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return (i >= 0 && i <= 9_007_199_254_740_991).then_some(i);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= 9_007_199_254_740_991.0 {
        Some(f as i64)
    } else {
        None
    }
}

pub(crate) fn same_local_day(a_ms: i64, b_ms: i64, tz: &TimeZone) -> bool {
    let (Ok(ta), Ok(tb)) = (
        Timestamp::from_millisecond(a_ms),
        Timestamp::from_millisecond(b_ms),
    ) else {
        return false;
    };
    ta.to_zoned(tz.clone()).date() == tb.to_zoned(tz.clone()).date()
}

// ---------------------------------------------------------------------------
// Extra folder safety check (mirrors `src/shared/bots.ts::checkBotExtraFolderSafety`)
// ---------------------------------------------------------------------------

const BLOCKED_SECRET_SEGMENTS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".gpg",
    ".aws",
    ".kube",
    ".docker",
    ".azure",
    ".gcloud",
    ".password-store",
    ".1password",
    ".op",
    ".bitwarden",
    ".pki",
    ".git",
];

const BLOCKED_SECRET_CHAINS: &[&[&str]] = &[
    &["library", "keychains"],
    &["library", "security"],
    &["library", "cookies"],
    &[".config", "gcloud"],
    &[".config", "gh"],
    &[".config", "op"],
    &[".config", "1password"],
    &[".config", "sops"],
    &[".config", "aws"],
    &[".local", "share", "keyrings"],
    &["appdata", "roaming", "microsoft", "protect"],
    &["appdata", "roaming", "microsoft", "credentials"],
    &["appdata", "roaming", "microsoft", "crypto"],
    &["appdata", "local", "microsoft", "credentials"],
    &["appdata", "local", "microsoft", "vault"],
];

const WINDOWS_BLOCKED_SYSTEM_ROOT_SEGMENTS: &[&str] = &[
    "windows",
    "system volume information",
    "$recycle.bin",
    "recovery",
    "boot",
    "efi",
];

const WINDOWS_BLOCKED_EXACT_ROOT_SEGMENTS: &[&str] = &[
    "users",
    "programdata",
    "program files",
    "program files (x86)",
];

const POSIX_BLOCKED_SYSTEM_PREFIXES: &[&str] = &[
    "/etc",
    "/private/etc",
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/libexec",
    "/lib",
    "/lib64",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/root",
    "/var/root",
    "/private/var/root",
    "/var/db",
    "/private/var/db",
    "/run",
    "/var/run",
    "/private/var/run",
    "/system",
    "/library/keychains",
    "/library/security",
    "/library/preferences/systemconfiguration",
    "/library/launchdaemons",
    "/library/launchagents",
];

const POSIX_BLOCKED_EXACT_ROOTS: &[&str] = &[
    "/users",
    "/home",
    "/volumes",
    "/mnt",
    "/media",
    "/usr",
    "/var",
    "/private",
    "/private/var",
    "/library",
    "/applications",
    "/opt",
];

fn is_blocked_env_segment(seg: &str) -> bool {
    let Some(rest) = seg.strip_prefix(".env") else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with('.')
        || rest.starts_with('_')
        || rest.starts_with('-')
        || rest == "rc"
}

fn strip_windows_extended_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    if let Some(rest) = path.strip_prefix(r"\\.\") {
        return rest.to_owned();
    }
    path.to_owned()
}

fn is_windows_abs_path(cleaned: &str) -> bool {
    let b = cleaned.as_bytes();
    let is_drive = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/');
    if is_drive {
        return true;
    }
    if let Some(rest) = cleaned.strip_prefix(r"\\") {
        let mut parts = rest.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        return !server.is_empty() && !share.is_empty();
    }
    false
}

fn normalize_path_segments(raw_segs: impl Iterator<Item = impl AsRef<str>>) -> Vec<String> {
    let mut out = Vec::new();
    for seg in raw_segs {
        let s = seg.as_ref();
        if s.is_empty() || s == "." {
            continue;
        }
        if s == ".." {
            out.pop();
        } else {
            out.push(s.to_owned());
        }
    }
    out
}

pub(crate) fn is_safe_extra_folder(folder_path: &str) -> bool {
    let trimmed = folder_path.trim();
    if trimmed.is_empty() || trimmed.contains(['\0', '\r', '\n']) {
        return false;
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        return false;
    }

    let cleaned_win = strip_windows_extended_prefix(trimmed);
    let is_win = is_windows_abs_path(&cleaned_win);

    let (is_drive, segments) = if is_win {
        let norm_sep = cleaned_win.replace('/', "\\");
        if let Some(rest) = norm_sep.strip_prefix(r"\\") {
            let parts: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
            if parts.len() < 3 {
                return false;
            }
            let segs = normalize_path_segments(parts[2..].iter());
            if segs.is_empty() {
                return false;
            }
            (false, segs)
        } else {
            let tail = &norm_sep[3..];
            let segs = normalize_path_segments(tail.split('\\'));
            if segs.is_empty() {
                return false;
            }
            (true, segs)
        }
    } else if trimmed.starts_with('/') {
        let segs = normalize_path_segments(trimmed[1..].split('/'));
        if segs.is_empty() {
            return false;
        }
        (false, segs)
    } else {
        return false;
    };

    let lower: Vec<String> = segments
        .iter()
        .map(|s| {
            let s = if is_win {
                s.trim_end_matches(['.', ' '])
            } else {
                s.as_str()
            };
            s.to_ascii_lowercase()
        })
        .collect();

    if lower.iter().any(|s| s == ".kettu") {
        return false;
    }
    for seg in &lower {
        if BLOCKED_SECRET_SEGMENTS.contains(&seg.as_str()) || is_blocked_env_segment(seg) {
            return false;
        }
    }
    for chain in BLOCKED_SECRET_CHAINS {
        if lower.len() >= chain.len()
            && lower
                .windows(chain.len())
                .any(|w| w.iter().map(String::as_str).eq(chain.iter().copied()))
        {
            return false;
        }
    }

    if is_win {
        if is_drive {
            let first = lower[0].as_str();
            if WINDOWS_BLOCKED_SYSTEM_ROOT_SEGMENTS.contains(&first) {
                return false;
            }
            if lower.len() == 1 && WINDOWS_BLOCKED_EXACT_ROOT_SEGMENTS.contains(&first) {
                return false;
            }
            if lower.len() == 2 && first == "users" {
                return false;
            }
        }
    } else {
        let lower_posix = format!("/{}", lower.join("/"));
        if POSIX_BLOCKED_EXACT_ROOTS.contains(&lower_posix.as_str()) {
            return false;
        }
        for prefix in POSIX_BLOCKED_SYSTEM_PREFIXES {
            if lower_posix == *prefix
                || lower_posix
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
            {
                return false;
            }
        }
        if lower.len() == 2 && (lower[0] == "users" || lower[0] == "home") {
            return false;
        }
    }

    true
}

// ---------------------------------------------------------------------------
// Stored domain structs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PageCursor {
    pub(crate) at: u64,
    pub(crate) id: String,
}

fn compare_cursors(a: &PageCursor, b: &PageCursor) -> Ordering {
    b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id))
}

fn is_past_cursor(cursor: &PageCursor, before: &PageCursor) -> bool {
    compare_cursors(before, cursor) == Ordering::Less
}

#[derive(Clone, Debug)]
pub(crate) enum StoredBotAvatar {
    Preset {
        preset: &'static str,
        palette: &'static str,
    },
    Monogram {
        text: String,
        palette: &'static str,
    },
    Image {
        crop: Option<(f64, f64, f64)>,
    },
    Pack {
        pack_id: String,
        avatar_id: String,
        mode: &'static str,
        palette: Option<&'static str>,
        states: Vec<&'static str>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum StoredBotGrant {
    Project {
        host_id: Option<String>,
        host_name: Option<String>,
        path: String,
        name: Option<String>,
        level: &'static str,
    },
    Folder {
        host_id: Option<String>,
        host_name: Option<String>,
        path: String,
        name: Option<String>,
        level: &'static str,
    },
    Computer {
        host_id: Option<String>,
        host_name: Option<String>,
        level: &'static str,
    },
    Ssh {
        server_id: String,
        name: Option<String>,
        level: &'static str,
    },
    McpTool {
        server: String,
        tool: String,
        granted_at: Option<i64>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum StoredGrantHoldRef {
    Ssh { server_id: String },
    Channel { channel_key: String },
    Webhook { webhook_id: String },
}

#[derive(Clone, Debug)]
pub(crate) struct StoredGrantHold {
    pub(crate) target: StoredGrantHoldRef,
    pub(crate) was: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotLimits {
    pub(crate) max_concurrent: Option<i64>,
    pub(crate) max_daily: Option<i64>,
    pub(crate) time_limit_minutes: Option<i64>,
    pub(crate) max_unattended_rounds: Option<i64>,
    pub(crate) inactivity_limit_minutes: Option<i64>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotNotify {
    pub(crate) waiting: bool,
    pub(crate) done: bool,
    pub(crate) failed: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotCollab {
    pub(crate) accept_handoffs: bool,
    pub(crate) private: bool,
    pub(crate) exceptions: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotChatChannel {
    pub(crate) channel_key: String,
    pub(crate) chat_title: Option<String>,
    pub(crate) key_title: Option<String>,
    pub(crate) direct: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotChat {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    pub(crate) session_id: Option<String>,
    pub(crate) title: String,
    pub(crate) archived: bool,
    pub(crate) level: Option<&'static str>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) channel: Option<StoredBotChatChannel>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotRelocation {
    pub(crate) host_id: Option<String>,
    pub(crate) host_name: Option<String>,
    pub(crate) at: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotCreatedBy {
    pub(crate) kind: String,
    pub(crate) bot_id: Option<String>,
    pub(crate) request: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotTool {
    pub(crate) kind: &'static str,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) title: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredWebhookMeta {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) max_level: &'static str,
}

#[derive(Clone, Debug)]
pub(super) struct ExternalSummary {
    pub(super) provider: String,
    color: Option<&'static str>,
    receive_off: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBot {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) handle: String,
    pub(crate) description: String,
    pub(crate) avatar: StoredBotAvatar,
    pub(crate) agent_id: String,
    pub(super) external: Option<ExternalSummary>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) grants: Vec<StoredBotGrant>,
    pub(crate) grant_holds: Vec<StoredGrantHold>,
    pub(crate) webhooks_meta: Vec<StoredWebhookMeta>,
    pub(crate) limits: StoredBotLimits,
    pub(crate) paused: bool,
    pub(crate) main_session_id: Option<String>,
    pub(crate) default_chat_id: Option<String>,
    pub(crate) chats: Vec<StoredBotChat>,
    pub(crate) chat_level: Option<&'static str>,
    pub(crate) notify: StoredBotNotify,
    pub(crate) collab: StoredBotCollab,
    pub(crate) show_work_in_projects: bool,
    pub(crate) own_tools: Vec<StoredBotTool>,
    pub(crate) installed_tools: bool,
    pub(crate) sync_mode: &'static str,
    pub(crate) relocated_to: Option<StoredBotRelocation>,
    pub(crate) role_changed_at: Option<i64>,
    pub(crate) unread: bool,
    pub(crate) created_by: Option<StoredBotCreatedBy>,
    pub(crate) last_work_at: Option<i64>,
    pub(crate) idle_dismissed_at: Option<i64>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    // Fail-closed flags checked by `bots.rs`.
    pub(crate) is_external: bool,
    pub(crate) legacy_topics: bool,
    pub(crate) legacy_limits: bool,
    pub(crate) legacy_grants: bool,
    pub(crate) relocated_leaving: bool,
    pub(crate) has_enabled_channel: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredDelivery {
    pub(crate) empty: bool,
    pub(crate) choice: Option<String>,
    pub(crate) cleaned_at: Option<i64>,
    pub(crate) passed_at: Option<i64>,
    pub(crate) stopped_at: Option<i64>,
    pub(crate) triaging: bool,
    pub(crate) has_running_step: bool,
    pub(crate) has_non_cleanup_step: bool,
    pub(crate) merged: bool,
    pub(crate) has_failed_step: bool,
    pub(crate) has_unfinished_step: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredBotRequest {
    pub(crate) id: String,
    pub(crate) bot_id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) source_kind: String,
    pub(crate) source_session_id: Option<String>,
    pub(crate) target_host_id: Option<String>,
    pub(crate) project_path: String,
    pub(crate) project_name: String,
    pub(crate) workspace: bool,
    pub(crate) extra_folder: bool,
    pub(crate) agent_id: String,
    pub(crate) level: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) escalated_session_id: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) failure_seen: Option<bool>,
    pub(crate) superseded_by: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) started_at: Option<i64>,
    pub(crate) ended_at: Option<i64>,
    pub(crate) archived_at: Option<i64>,
    pub(crate) delivery: Option<StoredDelivery>,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredHandoffView {
    pub(crate) id: String,
    pub(crate) from_bot_id: Option<String>,
    pub(crate) to_bot_id: String,
    pub(crate) title: String,
    pub(crate) chain: Vec<String>,
    pub(crate) status: &'static str,
    pub(crate) created_at: i64,
    pub(crate) ended_at: Option<i64>,
}

// ---------------------------------------------------------------------------
// Parsing on-disk Bot records
// ---------------------------------------------------------------------------

pub(crate) fn parse_stored_bot(
    raw: &Value,
    expected_id: &str,
    saved_chats: &[StoredBotChat],
) -> Result<StoredBot, &'static str> {
    let o = raw.as_object().ok_or("request_failed")?;

    let id = o
        .get("id")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    if id != expected_id || !is_bot_id(id) {
        return Err("request_failed");
    }
    let name = o
        .get("name")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    if name.is_empty() || utf16_len(name) > BOT_NAME_CHARS {
        return Err("request_failed");
    }
    let handle = o
        .get("handle")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    if !is_bot_handle(handle) {
        return Err("request_failed");
    }
    let agent_id = o
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    if !is_agent_id(agent_id) {
        return Err("request_failed");
    }

    let is_external =
        harness_of(agent_id) == "external" || o.get("external").is_some_and(|v| !v.is_null());
    // is_agent_id has checked the provider and suffix. Keep is_external fail-closed
    // for inbound dispatch even if the account metadata does not match.
    let external = agent_id
        .strip_prefix("external~")
        .and_then(|id| id.split_once('-'))
        .filter(|(provider, _)| raw["external"]["provider"] == *provider)
        .map(|(provider, _)| ExternalSummary {
            provider: provider.to_owned(),
            color: EXTERNAL_COLORS
                .iter()
                .copied()
                .find(|color| raw["external"]["color"] == *color),
            receive_off: raw["external"]["receiveOff"] == true,
        });
    let legacy_topics = !o.get("chats").is_some_and(Value::is_array);
    let legacy_limits = o.get("limitsVersion").and_then(Value::as_i64) != Some(BOT_LIMITS_VERSION);
    let legacy_grants = o
        .get("grantsVersion")
        .and_then(Value::as_i64)
        .is_none_or(|v| v < BOT_GRANTS_VERSION);

    let description = o
        .get("description")
        .and_then(Value::as_str)
        .map(|s| slice_utf16(s, BOT_DESCRIPTION_CHARS))
        .unwrap_or_default();

    let avatar = o
        .get("avatar")
        .and_then(parse_avatar)
        .unwrap_or(StoredBotAvatar::Preset {
            preset: "fox",
            palette: "fox",
        });

    let grants = parse_grants(o.get("grants"));
    let limits = parse_limits(o.get("limits"));

    let mut has_enabled_channel = false;
    let mut channel_max_levels: HashMap<String, &'static str> = HashMap::new();
    if let Some(channels) = o.get("channels").and_then(Value::as_object) {
        for (key, ch_val) in channels {
            if let Some(ch_obj) = ch_val.as_object() {
                if ch_obj.get("enabled").and_then(Value::as_bool) == Some(true) {
                    has_enabled_channel = true;
                }
                let max_level = ch_obj
                    .get("maxLevel")
                    .and_then(Value::as_str)
                    .filter(|s| is_grant_level(s))
                    .map(upgrade_grant_level)
                    .unwrap_or("read");
                channel_max_levels.insert(key.clone(), max_level);
            }
        }
    }

    let mut webhooks_meta = Vec::new();
    if let Some(hooks) = o.get("webhooks").and_then(Value::as_array) {
        for hook_val in hooks {
            let Some(h) = hook_val.as_object() else {
                continue;
            };
            if let Some(hid) = h.get("id").and_then(Value::as_str)
                && !hid.is_empty()
            {
                let hname = h
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let max_level = h
                    .get("maxLevel")
                    .and_then(Value::as_str)
                    .filter(|s| is_grant_level(s))
                    .map(upgrade_grant_level)
                    .unwrap_or("read");
                webhooks_meta.push(StoredWebhookMeta {
                    id: hid.to_owned(),
                    name: hname,
                    max_level,
                });
            }
        }
    }

    let mut grant_holds = parse_grant_holds(o.get("grantHolds"));
    // Mirror `withRaisedWebhooks`: add a hold if any webhook stored a level that
    // `upgradeBotGrantLevel` raised from `write`/`commands` to `full`.
    if let Some(hooks) = o.get("webhooks").and_then(Value::as_array) {
        for hook_val in hooks {
            let Some(h) = hook_val.as_object() else {
                continue;
            };
            let Some(hid) = h.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(raw_level) = h.get("maxLevel").and_then(Value::as_str) else {
                continue;
            };
            if is_grant_level(raw_level) && upgrade_grant_level(raw_level) != raw_level {
                let already = grant_holds.iter().any(|hold| {
                    matches!(&hold.target, StoredGrantHoldRef::Webhook { webhook_id } if webhook_id == hid)
                });
                if !already {
                    grant_holds.push(StoredGrantHold {
                        target: StoredGrantHoldRef::Webhook {
                            webhook_id: hid.to_owned(),
                        },
                        was: match raw_level {
                            "write" => Some("write"),
                            "commands" => Some("commands"),
                            _ => None,
                        },
                    });
                }
            }
        }
    }
    // Mirror `settleBotGrantHolds`.
    grant_holds.retain(|hold| match &hold.target {
        StoredGrantHoldRef::Ssh { server_id } => grants
            .iter()
            .any(|g| matches!(g, StoredBotGrant::Ssh { server_id: sid, .. } if sid == server_id)),
        StoredGrantHoldRef::Channel { channel_key } => channel_max_levels
            .get(channel_key)
            .is_some_and(|&lvl| lvl != "read"),
        StoredGrantHoldRef::Webhook { webhook_id } => webhooks_meta
            .iter()
            .find(|w| w.id == *webhook_id)
            .is_some_and(|w| w.max_level != "read"),
    });

    let created_at = finite_non_neg_i64(o.get("createdAt")).unwrap_or(0);
    let updated_at = finite_non_neg_i64(o.get("updatedAt")).unwrap_or(created_at);
    let created_by = parse_created_by(o.get("createdBy"));
    let last_work_at = finite_pos_i64(o.get("lastWorkAt"));
    let idle_dismissed_at = finite_pos_i64(o.get("idleDismissedAt"));
    let role_changed_at = finite_pos_i64(o.get("roleChangedAt"));
    let sync_mode = match o.get("syncMode").and_then(Value::as_str) {
        Some("replica") => "replica",
        _ => "single_host",
    };

    let (raw_relocated, relocated_leaving) = parse_relocation(o.get("relocatedTo"));
    let relocated_to = if sync_mode == "replica" && !relocated_leaving {
        None
    } else {
        raw_relocated
    };
    let paused = if sync_mode == "replica" && o.get("relocatedTo").is_some_and(Value::is_object) {
        false
    } else {
        o.get("paused").and_then(Value::as_bool) == Some(true)
    };

    let notify = parse_notify(o.get("notify"));
    let collab = parse_collab(o.get("collab"));
    let main_session_id = o
        .get("mainSessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let default_chat_id = o
        .get("defaultChatId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let merged_raw_chats = merge_saved_chats(o.get("chats"), saved_chats);
    let chats = normalize_bot_chats(
        &merged_raw_chats,
        main_session_id.as_deref(),
        default_chat_id.as_deref(),
        created_at,
    );
    let resolved_default = bot_default_chat(
        &chats,
        main_session_id.as_deref(),
        default_chat_id.as_deref(),
        created_at,
    );
    let resolved_main_session_id = resolved_default
        .and_then(|c| c.session_id)
        .or(main_session_id);

    let chat_level = o
        .get("chatLevel")
        .and_then(Value::as_str)
        .filter(|s| is_grant_level(s))
        .map(upgrade_grant_level);

    let own_tools = parse_own_tools(o.get("ownTools"));
    let installed_tools = o.get("installedTools").and_then(Value::as_bool) != Some(false);

    Ok(StoredBot {
        id: id.to_owned(),
        name: name.to_owned(),
        handle: handle.to_owned(),
        description,
        avatar,
        agent_id: agent_id.to_owned(),
        external,
        model: o
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        effort: o
            .get("effort")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        grants,
        grant_holds,
        webhooks_meta,
        limits,
        paused,
        main_session_id: resolved_main_session_id,
        default_chat_id,
        chats,
        chat_level,
        notify,
        collab,
        show_work_in_projects: o.get("showWorkInProjects").and_then(Value::as_bool) == Some(true),
        own_tools,
        installed_tools,
        sync_mode,
        relocated_to,
        role_changed_at,
        unread: o.get("unread").and_then(Value::as_bool) == Some(true),
        created_by,
        last_work_at,
        idle_dismissed_at,
        created_at,
        updated_at,
        is_external,
        legacy_topics,
        legacy_limits,
        legacy_grants,
        relocated_leaving,
        has_enabled_channel,
    })
}

fn parse_avatar(val: &Value) -> Option<StoredBotAvatar> {
    let o = val.as_object()?;
    let kind = o.get("kind").and_then(Value::as_str)?;
    match kind {
        "preset" => {
            let preset = map_avatar_preset(o.get("preset").and_then(Value::as_str)?)?;
            let palette_raw = o.get("palette").and_then(Value::as_str)?;
            let &palette = BOT_AVATAR_PALETTES.iter().find(|&&p| p == palette_raw)?;
            Some(StoredBotAvatar::Preset { preset, palette })
        }
        "monogram" => {
            let text = o.get("text").and_then(Value::as_str)?;
            let trimmed = text.trim();
            let count = trimmed.chars().count();
            if count == 0 || count > 2 {
                return None;
            }
            let palette_raw = o.get("palette").and_then(Value::as_str)?;
            let &palette = BOT_AVATAR_PALETTES.iter().find(|&&p| p == palette_raw)?;
            Some(StoredBotAvatar::Monogram {
                text: text.to_owned(),
                palette,
            })
        }
        "image" => {
            let file = o.get("file").and_then(Value::as_str)?;
            if !is_safe_avatar_file(file) {
                return None;
            }
            let crop = match o.get("crop") {
                None | Some(Value::Null) => None,
                Some(crop_val) => {
                    let c = crop_val.as_object()?;
                    let x = c.get("x").and_then(Value::as_f64)?;
                    let y = c.get("y").and_then(Value::as_f64)?;
                    let scale = c.get("scale").and_then(Value::as_f64)?;
                    if !x.is_finite()
                        || !y.is_finite()
                        || !scale.is_finite()
                        || !(0.5..=4.0).contains(&scale)
                    {
                        return None;
                    }
                    Some((x, y, scale))
                }
            };
            Some(StoredBotAvatar::Image { crop })
        }
        "pack" => {
            let pack_id = o.get("packId").and_then(Value::as_str)?;
            let avatar_id = o.get("avatarId").and_then(Value::as_str)?;
            let mode = match o.get("mode").and_then(Value::as_str)? {
                "tinted" => "tinted",
                "fullBleed" => "fullBleed",
                _ => return None,
            };
            let file = o.get("file").and_then(Value::as_str)?;
            if !is_valid_avatar_pack_id(pack_id)
                || !is_valid_avatar_pack_avatar_id(avatar_id)
                || !is_safe_avatar_file(file)
            {
                return None;
            }
            let palette = match o.get("palette") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let raw = v.as_str()?;
                    let &p = BOT_AVATAR_PALETTES.iter().find(|&&p| p == raw)?;
                    Some(p)
                }
            };
            let mut states: Vec<&'static str> = vec!["idle"];
            if let Some(sf_val) = o.get("stateFiles") {
                let sf = sf_val.as_object()?;
                for (k, v) in sf {
                    let Some(&state) = BOT_AVATAR_STATES.iter().find(|&&s| s == k.as_str()) else {
                        return None;
                    };
                    let fname = v.as_str()?;
                    if !is_safe_avatar_file(fname) {
                        return None;
                    }
                    if !states.contains(&state) {
                        states.push(state);
                    }
                }
                // Preserve canonical BOT_AVATAR_STATES order matching `projectBotAvatar`.
                states.sort_by_key(|s| {
                    BOT_AVATAR_STATES
                        .iter()
                        .position(|c| c == s)
                        .unwrap_or(usize::MAX)
                });
            }
            Some(StoredBotAvatar::Pack {
                pack_id: pack_id.to_owned(),
                avatar_id: avatar_id.to_owned(),
                mode,
                palette,
                states,
            })
        }
        _ => None,
    }
}

fn place_path_key(host_id: Option<&str>, path: &str) -> String {
    let host = host_id.unwrap_or("local");
    let norm = path.trim().replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    let key_path = if trimmed.is_empty() {
        norm.as_str()
    } else {
        trimmed
    };
    if is_windows_abs_path(&strip_windows_extended_prefix(path.trim())) {
        format!("{host}:{}", key_path.to_ascii_lowercase())
    } else {
        format!("{host}:{key_path}")
    }
}

fn grant_dedup_key(grant: &StoredBotGrant) -> String {
    match grant {
        StoredBotGrant::Ssh { server_id, .. } => format!("ssh:{server_id}"),
        StoredBotGrant::McpTool { server, tool, .. } => format!("mcp_tool:{server}:{tool}"),
        StoredBotGrant::Computer { host_id, .. } => {
            format!("computer:{}", host_id.as_deref().unwrap_or("local"))
        }
        StoredBotGrant::Project { host_id, path, .. } => {
            format!("project:{}", place_path_key(host_id.as_deref(), path))
        }
        StoredBotGrant::Folder { host_id, path, .. } => {
            format!("folder:{}", place_path_key(host_id.as_deref(), path))
        }
    }
}

fn parse_grants(raw: Option<&Value>) -> Vec<StoredBotGrant> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, StoredBotGrant> = HashMap::new();

    for item in arr {
        let Some(o) = item.as_object() else {
            continue;
        };
        let Some(kind) = o.get("kind").and_then(Value::as_str) else {
            continue;
        };

        let mut grant = match kind {
            "ssh" => {
                let Some(server_id) = o.get("serverId").and_then(Value::as_str).map(str::trim)
                else {
                    continue;
                };
                if server_id.is_empty() {
                    continue;
                }
                let Some(lvl) = o.get("level").and_then(Value::as_str) else {
                    continue;
                };
                if !matches!(lvl, "read" | "exec") {
                    continue;
                }
                let name = o
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                StoredBotGrant::Ssh {
                    server_id: server_id.to_owned(),
                    name,
                    level: "exec",
                }
            }
            "mcp_tool" => {
                let Some(server) = o.get("server").and_then(Value::as_str).map(str::trim) else {
                    continue;
                };
                let Some(tool) = o.get("tool").and_then(Value::as_str).map(str::trim) else {
                    continue;
                };
                if !is_mcp_identifier(server) || !is_mcp_identifier(tool) {
                    continue;
                }
                let granted_at = finite_non_neg_i64(o.get("grantedAt"));
                StoredBotGrant::McpTool {
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                    granted_at,
                }
            }
            "computer" | "project" | "folder" => {
                let host_id = match o.get("hostId") {
                    Some(Value::Null) => None,
                    Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                    _ => continue,
                };
                let Some(raw_level) = o.get("level").and_then(Value::as_str) else {
                    continue;
                };
                if !is_grant_level(raw_level) {
                    continue;
                }
                let level = upgrade_grant_level(raw_level);
                let host_name = o
                    .get("hostName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if kind == "computer" {
                    StoredBotGrant::Computer {
                        host_id,
                        host_name,
                        level,
                    }
                } else {
                    let Some(path) = o.get("path").and_then(Value::as_str).map(str::trim) else {
                        continue;
                    };
                    if path.is_empty() {
                        continue;
                    }
                    let name = o
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if kind == "project" {
                        StoredBotGrant::Project {
                            host_id,
                            host_name,
                            path: path.to_owned(),
                            name,
                            level,
                        }
                    } else {
                        StoredBotGrant::Folder {
                            host_id,
                            host_name,
                            path: path.to_owned(),
                            name,
                            level,
                        }
                    }
                }
            }
            _ => continue,
        };

        // Mirror `normalizeBotGrants` project-over-folder collapsing.
        match &mut grant {
            StoredBotGrant::Project {
                host_id,
                path,
                level,
                ..
            } => {
                let fkey = format!("folder:{}", place_path_key(host_id.as_deref(), path));
                if let Some(StoredBotGrant::Folder { level: flvl, .. }) = by_key.remove(&fkey) {
                    order.retain(|k| k != &fkey);
                    if grant_level_rank(flvl) > grant_level_rank(level) {
                        *level = flvl;
                    }
                }
            }
            StoredBotGrant::Folder {
                host_id,
                path,
                level,
                ..
            } => {
                let pkey = format!("project:{}", place_path_key(host_id.as_deref(), path));
                if let Some(StoredBotGrant::Project { level: plvl, .. }) = by_key.get_mut(&pkey) {
                    if grant_level_rank(level) > grant_level_rank(plvl) {
                        *plvl = *level;
                    }
                    continue;
                }
            }
            _ => {}
        }

        let key = grant_dedup_key(&grant);
        if by_key.remove(&key).is_some() {
            order.retain(|k| k != &key);
        }
        if by_key.len() >= BOT_MAX_GRANTS {
            continue;
        }
        order.push(key.clone());
        by_key.insert(key, grant);
    }

    order
        .into_iter()
        .filter_map(|k| by_key.remove(&k))
        .filter(|g| match g {
            StoredBotGrant::Folder { path, .. } => is_safe_extra_folder(path),
            _ => true,
        })
        .collect()
}

fn parse_grant_holds(raw: Option<&Value>) -> Vec<StoredGrantHold> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<StoredGrantHold> = Vec::new();
    for item in arr {
        let Some(o) = item.as_object() else {
            continue;
        };
        let target = match o.get("kind").and_then(Value::as_str) {
            Some("ssh") => {
                let Some(sid) = o.get("serverId").and_then(Value::as_str) else {
                    continue;
                };
                StoredGrantHoldRef::Ssh {
                    server_id: sid.to_owned(),
                }
            }
            Some("channel") => {
                let Some(ck) = o.get("channelKey").and_then(Value::as_str) else {
                    continue;
                };
                StoredGrantHoldRef::Channel {
                    channel_key: ck.to_owned(),
                }
            }
            Some("webhook") => {
                let Some(wid) = o.get("webhookId").and_then(Value::as_str) else {
                    continue;
                };
                StoredGrantHoldRef::Webhook {
                    webhook_id: wid.to_owned(),
                }
            }
            _ => continue,
        };
        let dup = out
            .iter()
            .any(|existing| match (&existing.target, &target) {
                (
                    StoredGrantHoldRef::Ssh { server_id: a },
                    StoredGrantHoldRef::Ssh { server_id: b },
                ) => a == b,
                (
                    StoredGrantHoldRef::Channel { channel_key: a },
                    StoredGrantHoldRef::Channel { channel_key: b },
                ) => a == b,
                (
                    StoredGrantHoldRef::Webhook { webhook_id: a },
                    StoredGrantHoldRef::Webhook { webhook_id: b },
                ) => a == b,
                _ => false,
            });
        if dup {
            continue;
        }
        let was = o.get("was").and_then(Value::as_str).and_then(|s| match s {
            "read" => Some("read"),
            "write" => Some("write"),
            "commands" => Some("commands"),
            "full" => Some("full"),
            _ => None,
        });
        out.push(StoredGrantHold { target, was });
    }
    out
}

fn clamp_opt_int(val: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let v = val?;
    if v.is_null() {
        return None;
    }
    let n = exact_safe_int(Some(v))?;
    Some(n.clamp(min, max))
}

fn parse_limits(raw: Option<&Value>) -> StoredBotLimits {
    let Some(o) = raw.and_then(Value::as_object) else {
        return StoredBotLimits {
            max_concurrent: None,
            max_daily: None,
            time_limit_minutes: None,
            max_unattended_rounds: None,
            inactivity_limit_minutes: None,
        };
    };
    let time_limit_minutes = o
        .get("timeLimitMinutes")
        .and_then(|v| exact_safe_int(Some(v)))
        .filter(|n| TIME_LIMITS.contains(n));
    StoredBotLimits {
        max_concurrent: clamp_opt_int(
            o.get("maxConcurrent"),
            BOT_MAX_CONCURRENT_MIN,
            BOT_MAX_CONCURRENT_MAX,
        ),
        max_daily: clamp_opt_int(o.get("maxDaily"), BOT_MAX_DAILY_MIN, BOT_MAX_DAILY_MAX),
        time_limit_minutes,
        max_unattended_rounds: clamp_opt_int(
            o.get("maxUnattendedRounds"),
            BOT_MAX_ROUNDS_MIN,
            BOT_MAX_ROUNDS_MAX,
        ),
        inactivity_limit_minutes: clamp_opt_int(
            o.get("inactivityLimitMinutes"),
            BOT_INACTIVITY_LIMIT_MIN,
            BOT_INACTIVITY_LIMIT_MAX,
        ),
    }
}

fn parse_notify(raw: Option<&Value>) -> StoredBotNotify {
    let Some(o) = raw.and_then(Value::as_object) else {
        return StoredBotNotify {
            waiting: true,
            done: true,
            failed: true,
        };
    };
    StoredBotNotify {
        waiting: o.get("waiting").and_then(Value::as_bool) != Some(false),
        done: o.get("done").and_then(Value::as_bool) != Some(false),
        failed: o.get("failed").and_then(Value::as_bool) != Some(false),
    }
}

fn parse_collab(raw: Option<&Value>) -> StoredBotCollab {
    let Some(o) = raw.and_then(Value::as_object) else {
        return StoredBotCollab {
            accept_handoffs: true,
            private: false,
            exceptions: Vec::new(),
        };
    };
    let mut exceptions = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = o.get("exceptions").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && !s.is_empty()
                && utf16_len(s) <= 200
                && seen.insert(s.to_owned())
            {
                exceptions.push(s.to_owned());
                if exceptions.len() >= BOT_MAX_PRIVATE_EXCEPTIONS {
                    break;
                }
            }
        }
    }
    StoredBotCollab {
        accept_handoffs: o.get("acceptHandoffs").and_then(Value::as_bool) != Some(false),
        private: o.get("private").and_then(Value::as_bool) == Some(true),
        exceptions,
    }
}

fn parse_relocation(raw: Option<&Value>) -> (Option<StoredBotRelocation>, bool) {
    let Some(o) = raw.and_then(Value::as_object) else {
        return (None, false);
    };
    let host_id = match o.get("hostId") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return (None, false),
    };
    let host_name = o
        .get("hostName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let at = finite_non_neg_i64(o.get("at")).unwrap_or(0);
    let leaving = o.get("leaving").and_then(Value::as_bool) == Some(true);
    (
        Some(StoredBotRelocation {
            host_id,
            host_name,
            at,
        }),
        leaving,
    )
}

fn parse_created_by(raw: Option<&Value>) -> Option<StoredBotCreatedBy> {
    let o = raw?.as_object()?;
    let kind = o.get("kind").and_then(Value::as_str)?;
    if !matches!(kind, "user" | "bot" | "session") {
        return None;
    }
    let bot_id = o
        .get("botId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let request = o
        .get("request")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(StoredBotCreatedBy {
        kind: kind.to_owned(),
        bot_id,
        request,
    })
}

fn parse_own_tools(raw: Option<&Value>) -> Vec<StoredBotTool> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    const SKILL_SOURCES: &[&str] = &["catalog", "github", "local", "kettu"];
    const SERVER_SOURCES: &[&str] = &["registry", "manual", "kettu"];
    let mut out: Vec<StoredBotTool> = Vec::new();
    for item in arr {
        let Some(o) = item.as_object() else {
            continue;
        };
        let kind = match o.get("kind").and_then(Value::as_str) {
            Some("skill") => "skill",
            Some("mcp") => "mcp",
            _ => continue,
        };
        let Some(id) = o.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = o.get("name").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() || utf16_len(id) > 512 || name.is_empty() || utf16_len(name) > 200 {
            continue;
        }
        let Some(source) = o.get("source").and_then(Value::as_str) else {
            continue;
        };
        let sources = if kind == "skill" {
            SKILL_SOURCES
        } else {
            SERVER_SOURCES
        };
        if !sources.contains(&source) {
            continue;
        }
        if out.iter().any(|other| other.kind == kind && other.id == id) {
            continue;
        }
        let title = o
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty() && utf16_len(t) <= 200 && *t != name)
            .map(str::to_owned);
        out.push(StoredBotTool {
            kind,
            id: id.to_owned(),
            name: name.to_owned(),
            title,
        });
        if out.len() >= BOT_MAX_TOOLS {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Chats parsing, merging, and pagination
// ---------------------------------------------------------------------------

pub(crate) fn parse_bot_chat(raw: &Value) -> Option<StoredBotChat> {
    let o = raw.as_object()?;
    let id = o.get("id").and_then(Value::as_str)?;
    if id.is_empty() || utf16_len(id) > 64 {
        return None;
    }
    let kind = match o.get("kind").and_then(Value::as_str)? {
        "main" => "main",
        "user" => "user",
        "channel" => "channel",
        _ => return None,
    };
    let channel = if kind == "channel" {
        let ch = o.get("channel")?.as_object()?;
        let channel_key = clean_single_line(ch.get("channelKey").and_then(Value::as_str)?, 200);
        let chat_id = clean_single_line(ch.get("chatId").and_then(Value::as_str)?, 200);
        if channel_key.is_empty() || chat_id.is_empty() {
            return None;
        }
        let chat_title = ch
            .get("chatTitle")
            .and_then(Value::as_str)
            .map(|s| clean_single_line(s, BOT_CHAT_TITLE_CHARS))
            .filter(|s| !s.is_empty());
        let key = ch
            .get("key")
            .and_then(Value::as_str)
            .map(|s| clean_single_line(s, 200))
            .filter(|s| !s.is_empty());
        let key_title = if key.is_some() {
            ch.get("keyTitle")
                .and_then(Value::as_str)
                .map(|s| clean_single_line(s, BOT_CHAT_TITLE_CHARS))
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        Some(StoredBotChatChannel {
            channel_key,
            chat_title,
            key_title,
            direct: ch.get("direct").and_then(Value::as_bool) == Some(true),
        })
    } else {
        None
    };

    let created_at = finite_non_neg_i64(o.get("createdAt")).unwrap_or(0);
    let updated_at = finite_non_neg_i64(o.get("updatedAt"))
        .unwrap_or(0)
        .max(created_at);
    let title = o
        .get("title")
        .and_then(Value::as_str)
        .map(|s| clean_single_line(s, BOT_CHAT_TITLE_CHARS))
        .unwrap_or_default();
    let session_id = o
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let level = o
        .get("level")
        .and_then(Value::as_str)
        .and_then(|s| match s {
            "read" => Some("read"),
            "write" => Some("write"),
            "commands" => Some("commands"),
            "full" => Some("full"),
            _ => None,
        });

    Some(StoredBotChat {
        id: id.to_owned(),
        kind,
        session_id,
        title,
        archived: o.get("archived").and_then(Value::as_bool) == Some(true),
        level,
        created_at,
        updated_at,
        channel,
    })
}

fn merge_saved_chats(
    file_chats_val: Option<&Value>,
    saved: &[StoredBotChat],
) -> Vec<StoredBotChat> {
    let mut in_file_order = Vec::new();
    let mut in_file: HashMap<String, StoredBotChat> = HashMap::new();
    if let Some(arr) = file_chats_val.and_then(Value::as_array) {
        for item in arr {
            if let Some(chat) = parse_bot_chat(item)
                && !in_file.contains_key(&chat.id)
            {
                in_file_order.push(chat.id.clone());
                in_file.insert(chat.id.clone(), chat);
            }
        }
    }
    if saved.is_empty() {
        return in_file_order
            .into_iter()
            .filter_map(|id| in_file.remove(&id))
            .collect();
    }
    let mut merged = Vec::with_capacity(saved.len() + in_file.len());
    for chat in saved {
        if let Some(other) = in_file.remove(&chat.id) {
            if other.updated_at >= chat.updated_at {
                merged.push(other);
            } else {
                merged.push(chat.clone());
            }
        } else {
            merged.push(chat.clone());
        }
    }
    for id in in_file_order {
        if let Some(chat) = in_file.remove(&id) {
            merged.push(chat);
        }
    }
    merged
}

fn is_default_candidate(chat: &StoredBotChat) -> bool {
    !chat.archived && (chat.kind == "main" || chat.kind == "user")
}

fn unused_main_chat_id(chats: &[StoredBotChat]) -> String {
    let ids: HashSet<&str> = chats.iter().map(|c| c.id.as_str()).collect();
    if !ids.contains("main") {
        return "main".to_owned();
    }
    let mut index = ids.len();
    loop {
        let candidate = format!("main-{index}");
        if !ids.contains(candidate.as_str()) {
            return candidate;
        }
        index += 1;
    }
}

fn empty_main_chat(id: String, main_session_id: Option<&str>, created_at: i64) -> StoredBotChat {
    StoredBotChat {
        id,
        kind: "main",
        session_id: main_session_id.map(str::to_owned),
        title: String::new(),
        archived: false,
        level: None,
        created_at,
        updated_at: created_at,
        channel: None,
    }
}

pub(crate) fn bot_default_chat(
    chats: &[StoredBotChat],
    main_session_id: Option<&str>,
    default_chat_id: Option<&str>,
    created_at: i64,
) -> Option<StoredBotChat> {
    let open_personal: Vec<&StoredBotChat> =
        chats.iter().filter(|c| is_default_candidate(c)).collect();
    if open_personal.is_empty() {
        if chats.iter().any(|c| !c.archived) {
            return None;
        }
        return Some(empty_main_chat(
            unused_main_chat_id(chats),
            main_session_id,
            created_at,
        ));
    }
    if let Some(def_id) = default_chat_id
        && let Some(&picked) = open_personal.iter().find(|c| c.id == def_id)
    {
        return Some(picked.clone());
    }
    if let Some(msid) = main_session_id
        && let Some(&by_main) = open_personal
            .iter()
            .find(|c| c.session_id.as_deref() == Some(msid))
    {
        return Some(by_main.clone());
    }
    if let Some(&legacy_main) = open_personal.iter().find(|c| c.kind == "main") {
        return Some(legacy_main.clone());
    }
    let mut sorted = open_personal;
    sorted.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    sorted.first().map(|&c| c.clone())
}

pub(crate) fn bot_chats(
    raw: &[StoredBotChat],
    main_session_id: Option<&str>,
    default_chat_id: Option<&str>,
    created_at: i64,
) -> Vec<StoredBotChat> {
    if raw.is_empty() {
        return vec![empty_main_chat(
            "main".to_owned(),
            main_session_id,
            created_at,
        )];
    }
    let mut list = raw.to_vec();
    if !list.iter().any(|c| !c.archived) {
        let mut out = Vec::with_capacity(list.len() + 1);
        out.push(empty_main_chat(
            unused_main_chat_id(&list),
            main_session_id,
            created_at,
        ));
        out.extend(list);
        return out;
    }
    if let Some(msid) = main_session_id
        && !list
            .iter()
            .any(|c| !c.archived && c.session_id.as_deref() == Some(msid))
    {
        if let Some(idx) = list.iter().position(|c| !c.archived && c.kind == "main") {
            list[idx].session_id = Some(msid.to_owned());
        } else {
            let id = unused_main_chat_id(&list);
            list.insert(0, empty_main_chat(id, Some(msid), created_at));
        }
    }
    let Some(def) = bot_default_chat(&list, main_session_id, default_chat_id, created_at) else {
        return list;
    };
    if let Some(at) = list.iter().position(|c| c.id == def.id)
        && at > 0
    {
        let head = list.remove(at);
        list.insert(0, head);
    }
    list
}

fn normalize_bot_chats(
    raw: &[StoredBotChat],
    main_session_id: Option<&str>,
    default_chat_id: Option<&str>,
    created_at: i64,
) -> Vec<StoredBotChat> {
    let mut seen_ids = HashSet::new();
    let mut seen_sessions = HashSet::new();
    let mut valid = Vec::new();
    let mut has_main = false;

    for chat in raw {
        if seen_ids.contains(&chat.id) {
            continue;
        }
        if chat.kind == "main" {
            if has_main {
                continue;
            }
            has_main = true;
            let mut synced = chat.clone();
            synced.archived = false;
            synced.session_id = if default_chat_id.is_some_and(|d| d != chat.id) {
                chat.session_id.clone()
            } else {
                main_session_id
                    .map(str::to_owned)
                    .or_else(|| chat.session_id.clone())
            };
            if let Some(ref sid) = synced.session_id {
                if !seen_sessions.insert(sid.clone()) {
                    continue;
                }
            }
            seen_ids.insert(synced.id.clone());
            valid.push(synced);
            continue;
        }
        if let Some(ref sid) = chat.session_id {
            if !seen_sessions.insert(sid.clone()) {
                continue;
            }
        }
        seen_ids.insert(chat.id.clone());
        valid.push(chat.clone());
    }

    bot_chats(&valid, main_session_id, default_chat_id, created_at)
}

pub(crate) fn page_of<T: Clone, F: Fn(&T) -> PageCursor>(
    items: &[T],
    cursor_of: F,
    before: Option<&PageCursor>,
    limit: usize,
) -> (Vec<T>, Option<PageCursor>) {
    let mut page: Vec<(T, PageCursor)> = Vec::new();
    let mut more = false;
    for item in items.iter().rev() {
        let cursor = cursor_of(item);
        if let Some(b) = before
            && !is_past_cursor(&cursor, b)
        {
            continue;
        }
        let mut at = page.len();
        while at > 0 && compare_cursors(&cursor, &page[at - 1].1) == Ordering::Less {
            at -= 1;
        }
        if at < limit {
            page.insert(at, (item.clone(), cursor));
        } else {
            more = true;
        }
        if page.len() > limit {
            page.pop();
            more = true;
        }
    }
    let next_before = if more {
        page.last().map(|(_, c)| c.clone())
    } else {
        None
    };
    (page.into_iter().map(|(i, _)| i).collect(), next_before)
}

pub(crate) fn chat_cursor(chat: &StoredBotChat) -> PageCursor {
    PageCursor {
        at: chat.updated_at.max(0) as u64,
        id: chat.id.clone(),
    }
}

pub(crate) fn request_cursor(req: &StoredBotRequest) -> PageCursor {
    PageCursor {
        at: req.created_at.max(0) as u64,
        id: req.id.clone(),
    }
}

// ---------------------------------------------------------------------------
// Requests & handoff history parsing
// ---------------------------------------------------------------------------

pub(crate) fn is_terminal_status(status: &str) -> bool {
    matches!(status, "delivered" | "failed" | "cancelled" | "expired")
}

pub(crate) fn is_unseen_failure(req: &StoredBotRequest) -> bool {
    req.status == "failed" && req.failure_seen == Some(false) && req.superseded_by.is_none()
}

pub(crate) fn counts_toward_daily_limit(req: &StoredBotRequest) -> bool {
    req.started_at.is_some() || !is_terminal_status(&req.status)
}

pub(crate) fn bot_delivery_waits(delivery: Option<&StoredDelivery>) -> bool {
    let Some(d) = delivery else {
        return false;
    };
    if d.merged || d.passed_at.is_some() || d.triaging {
        return false;
    }
    let awaiting_choice =
        !d.empty && d.choice.is_none() && d.cleaned_at.is_none() && !d.has_non_cleanup_step;
    let stuck = !d.empty
        && d.choice.as_deref() != Some("discard")
        && d.cleaned_at.is_none()
        && (d.has_failed_step || (d.stopped_at.is_some() && d.has_unfinished_step));
    awaiting_choice || stuck
}

fn parse_delivery(raw: Option<&Value>) -> Option<StoredDelivery> {
    let o = raw?.as_object()?;
    let empty = o.get("empty").and_then(Value::as_bool) == Some(true);
    let choice = o.get("choice").and_then(Value::as_str).map(str::to_owned);
    let cleaned_at = finite_pos_i64(o.get("cleanedAt"));
    let passed_at = finite_pos_i64(o.get("passedAt"));
    let stopped_at = finite_pos_i64(o.get("stoppedAt"));
    let held = o.get("held").and_then(Value::as_bool) == Some(true);
    let triaging = o.get("triaging").and_then(Value::as_bool) == Some(true);

    let mut has_running_step = false;
    let mut has_non_cleanup_step = false;
    let mut merged = false;
    let mut has_failed_step = false;
    let mut has_unfinished_step = false;

    if let Some(steps) = o.get("steps").and_then(Value::as_array) {
        for step in steps {
            let Some(s) = step.as_object() else {
                continue;
            };
            let kind = s.get("kind").and_then(Value::as_str).unwrap_or("");
            let state = s.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "running" {
                has_running_step = true;
            }
            if kind == "merge" && state == "done" {
                merged = true;
            }
            if kind != "cleanup" {
                has_non_cleanup_step = true;
                if state == "failed" {
                    has_failed_step = true;
                }
                if state != "done" && !(held && kind == "merge") {
                    has_unfinished_step = true;
                }
            }
        }
    }

    Some(StoredDelivery {
        empty,
        choice,
        cleaned_at,
        passed_at,
        stopped_at,
        triaging,
        has_running_step,
        has_non_cleanup_step,
        merged,
        has_failed_step,
        has_unfinished_step,
    })
}

pub(crate) fn parse_stored_request(raw: &Value) -> Option<StoredBotRequest> {
    let o = raw.as_object()?;
    let id = o.get("id").and_then(Value::as_str)?;
    let bot_id = o.get("botId").and_then(Value::as_str)?;
    if !is_bot_id(bot_id) {
        return None;
    }
    let title = o.get("title").and_then(Value::as_str)?;
    let _prompt = o.get("prompt").and_then(Value::as_str)?;
    let project_path = o.get("projectPath").and_then(Value::as_str)?;
    let project_name = o.get("projectName").and_then(Value::as_str)?;
    let agent_id = o.get("agentId").and_then(Value::as_str)?;
    if !is_agent_id(agent_id) {
        return None;
    }
    let status = o.get("status").and_then(Value::as_str)?;

    let source_obj = o.get("source").and_then(Value::as_object);
    let source_kind = source_obj
        .and_then(|s| s.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("main");
    let source_session_id = source_obj
        .and_then(|s| s.get("sessionId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(StoredBotRequest {
        id: id.to_owned(),
        bot_id: bot_id.to_owned(),
        title: title.to_owned(),
        status: status.to_owned(),
        source_kind: source_kind.to_owned(),
        source_session_id,
        target_host_id: o
            .get("targetHostId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        project_path: project_path.to_owned(),
        project_name: project_name.to_owned(),
        workspace: o.get("workspace").and_then(Value::as_bool) == Some(true),
        extra_folder: o.get("extraFolder").and_then(Value::as_bool) == Some(true),
        agent_id: agent_id.to_owned(),
        level: o
            .get("level")
            .and_then(Value::as_str)
            .filter(|s| is_grant_level(s))
            .map(str::to_owned),
        session_id: o
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        escalated_session_id: o
            .get("escalatedSessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        summary: o.get("summary").and_then(Value::as_str).map(str::to_owned),
        error: o.get("error").and_then(Value::as_str).map(str::to_owned),
        failure_seen: o.get("failureSeen").and_then(Value::as_bool),
        superseded_by: o
            .get("supersededBy")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        created_at: finite_non_neg_i64(o.get("createdAt")).unwrap_or(0),
        updated_at: finite_non_neg_i64(o.get("updatedAt")).unwrap_or(0),
        started_at: finite_non_neg_i64(o.get("startedAt")),
        ended_at: finite_non_neg_i64(o.get("endedAt")),
        archived_at: finite_non_neg_i64(o.get("archivedAt")),
        delivery: parse_delivery(o.get("delivery")),
    })
}

pub(crate) fn parse_handoff_view(raw: &Value) -> Option<StoredHandoffView> {
    parse_handoff_view_with_running(raw, false)
}

pub(crate) fn parse_handoff_view_with_running(
    raw: &Value,
    preserve_running: bool,
) -> Option<StoredHandoffView> {
    let o = raw.as_object()?;
    let id = o.get("id").and_then(Value::as_str)?;
    let to_bot_id = o.get("toBotId").and_then(Value::as_str)?;
    let _from_session_id = o.get("fromSessionId").and_then(Value::as_str)?;
    let title = o.get("title").and_then(Value::as_str)?;
    let raw_status = o.get("status").and_then(Value::as_str)?;
    if id.is_empty()
        || !is_bot_id(to_bot_id)
        || !matches!(raw_status, "running" | "completed" | "failed")
    {
        return None;
    }
    let created_at = finite_non_neg_i64(o.get("createdAt"))?;
    let from_bot_id = o
        .get("fromBotId")
        .and_then(Value::as_str)
        .filter(|s| is_bot_id(s))
        .map(str::to_owned);

    let mut chain: Vec<String> = Vec::new();
    if let Some(arr) = o.get("chain").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && is_bot_id(s)
                && !chain.iter().any(|x| x == s)
            {
                chain.push(s.to_owned());
            }
        }
    }
    if chain.is_empty()
        && let Some(ref fbid) = from_bot_id
    {
        chain.push(fbid.clone());
    }
    chain.retain(|x| x != to_bot_id);
    chain.push(to_bot_id.to_owned());

    let status = match raw_status {
        "completed" => "completed",
        "running" if preserve_running => "running",
        _ => "failed",
    };

    Some(StoredHandoffView {
        id: id.to_owned(),
        from_bot_id,
        to_bot_id: to_bot_id.to_owned(),
        title: slice_utf16(title, BOT_HANDOFF_TITLE_CHARS),
        chain,
        status,
        created_at,
        ended_at: finite_non_neg_i64(o.get("endedAt")),
    })
}

pub(crate) fn handoff_views_for(
    bot_id: &str,
    history: &[StoredHandoffView],
    now_ms: i64,
) -> Vec<StoredHandoffView> {
    let since = now_ms.saturating_sub(BOT_HANDOFF_VIEW_DAYS_MS);
    history
        .iter()
        .filter(|item| {
            (item.chain.iter().any(|id| id == bot_id)
                || item.from_bot_id.as_deref() == Some(bot_id))
                && item.ended_at.unwrap_or(item.created_at) >= since
        })
        .take(BOT_HANDOFF_VIEW_MAX)
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// Request listing pagination (mirrors `RequestLedger::listed`)
// ---------------------------------------------------------------------------

pub(crate) struct ListedRequests {
    pub(crate) requests: Vec<StoredBotRequest>,
    pub(crate) older: HashMap<String, PageCursor>,
}

pub(crate) fn list_requests(
    all_requests: &[StoredBotRequest],
    tails: &HashMap<String, PageCursor>,
    now_ms: i64,
) -> ListedRequests {
    let mut by_bot: HashMap<&str, Vec<StoredBotRequest>> = HashMap::new();
    for req in all_requests {
        by_bot
            .entry(req.bot_id.as_str())
            .or_default()
            .push(req.clone());
    }

    let mut requests = Vec::new();
    let mut older = HashMap::new();

    for (bot_id, bot_reqs) in by_bot {
        let today = bot_reqs
            .iter()
            .filter(|r| now_ms.saturating_sub(r.created_at) < DAY_MS)
            .count();
        let limit = BOT_LIST_REQUESTS.max(today.min(BOT_LIST_DAY_REQUESTS));
        let tail = tails.get(bot_id);
        let whole: Vec<StoredBotRequest> = match tail {
            Some(t) => bot_reqs
                .iter()
                .filter(|r| compare_cursors(&request_cursor(r), t) != Ordering::Greater)
                .cloned()
                .collect(),
            None => bot_reqs.clone(),
        };
        let (items, before) = page_of(&whole, request_cursor, None, limit);
        let mut seen = HashSet::new();
        for item in items {
            if seen.insert(item.id.clone()) {
                requests.push(item);
            }
        }
        // Keep open requests (non-terminal, unseen failures, or waiting delivery).
        for req in bot_reqs {
            let open = !is_terminal_status(&req.status)
                || is_unseen_failure(&req)
                || (req.archived_at.is_none()
                    && req.superseded_by.is_none()
                    && bot_delivery_waits(req.delivery.as_ref()));
            if open && seen.insert(req.id.clone()) {
                requests.push(req);
            }
        }
        if let Some(cursor) = before.or_else(|| tail.cloned()) {
            older.insert(bot_id.to_owned(), cursor);
        }
    }

    requests.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    ListedRequests { requests, older }
}

// ---------------------------------------------------------------------------
// Wire projection (mirrors `live-bots.ts` & `live-bot-avatar.ts`)
// ---------------------------------------------------------------------------

fn project_avatar(avatar: &StoredBotAvatar, fallback_name: &str) -> Value {
    match avatar {
        StoredBotAvatar::Preset { preset, palette } => json!({
            "kind": "preset",
            "preset": preset,
            "palette": palette,
        }),
        StoredBotAvatar::Monogram { text, palette } => {
            let cleaned = clean_single_line(text, 4);
            let final_text = if cleaned.is_empty() {
                fallback_name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "B".to_owned())
            } else {
                cleaned
            };
            json!({
                "kind": "monogram",
                "text": final_text,
                "palette": palette,
            })
        }
        StoredBotAvatar::Pack {
            pack_id,
            avatar_id,
            mode,
            palette,
            states,
        } => {
            let mut obj = Map::new();
            obj.insert("kind".into(), json!("pack"));
            obj.insert("palette".into(), json!(palette.unwrap_or("fox")));
            obj.insert("mode".into(), json!(mode));
            if is_valid_avatar_pack_id(pack_id) {
                obj.insert("packId".into(), json!(pack_id));
            }
            if is_valid_avatar_pack_avatar_id(avatar_id) {
                obj.insert("avatarId".into(), json!(avatar_id));
            }
            obj.insert("states".into(), json!(states));
            obj.insert("isImage".into(), json!(true));
            Value::Object(obj)
        }
        StoredBotAvatar::Image { crop } => {
            let mut obj = Map::new();
            obj.insert("kind".into(), json!("image"));
            obj.insert("palette".into(), json!("fox"));
            if let Some((x, y, scale)) = *crop
                && x.is_finite()
                && y.is_finite()
                && scale.is_finite()
                && (-100.0..=100.0).contains(&x)
                && (-100.0..=100.0).contains(&y)
                && (0.5..=4.0).contains(&scale)
            {
                obj.insert("crop".into(), json!({ "x": x, "y": y, "scale": scale }));
            }
            obj.insert("isImage".into(), json!(true));
            Value::Object(obj)
        }
    }
}

fn is_bot_idle_eligible(bot: &StoredBot, last_activity_at: Option<i64>, now_ms: i64) -> bool {
    if !bot.webhooks_meta.is_empty() || bot.has_enabled_channel {
        return false;
    }
    let last_work = match (
        bot.last_work_at.filter(|&t| t > 0),
        last_activity_at.filter(|&t| t > 0),
    ) {
        (Some(p), Some(l)) => Some(p.max(l)),
        (Some(p), None) => Some(p),
        (None, Some(l)) => Some(l),
        (None, None) => None,
    };
    if let Some(dismissed) = bot.idle_dismissed_at.filter(|&t| t > 0) {
        if last_work.is_none_or(|lw| lw <= dismissed) {
            return false;
        }
    }
    let reference = last_work.or_else(|| (bot.created_at > 0).then_some(bot.created_at));
    let Some(ref_at) = reference else {
        return false;
    };
    now_ms.saturating_sub(ref_at) >= BOT_IDLE_MS
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BotWorkCounts {
    pub(crate) active: usize,
    pub(crate) needs_you: usize,
    pub(crate) pending_host: usize,
}

pub(crate) fn project_chat_wire(
    bot: &StoredBot,
    chat: &StoredBotChat,
    default_chat_id: Option<&str>,
) -> Option<Value> {
    if chat.id.is_empty() || has_control(&chat.id) {
        return None;
    }
    let is_channel = chat.kind == "channel";
    let session_id = chat
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty() && !has_control(s));
    let is_default = !is_channel && !chat.archived && default_chat_id == Some(chat.id.as_str());
    let ceiling = if is_channel
        && let Some(ref ch) = chat.channel
        && !ch.direct
        && bot.grant_holds.iter().any(|h| {
            matches!(&h.target, StoredGrantHoldRef::Channel { channel_key } if channel_key == &ch.channel_key)
        }) {
        "read"
    } else {
        "full"
    };

    let mut cobj = Map::new();
    cobj.insert("id".into(), json!(chat.id));
    cobj.insert("kind".into(), json!(chat.kind));
    cobj.insert("sessionId".into(), json!(session_id));
    cobj.insert(
        "title".into(),
        json!(clean_single_line(&chat.title, BOT_CHAT_TITLE_CHARS)),
    );
    cobj.insert("isDefault".into(), json!(is_default));
    cobj.insert("archived".into(), json!(chat.archived));
    cobj.insert("level".into(), json!(chat.level));
    cobj.insert("createdAt".into(), json!(chat.created_at.max(0)));
    cobj.insert("updatedAt".into(), json!(chat.updated_at.max(0)));
    if is_channel && let Some(ref ch) = chat.channel {
        let ch_title = ch
            .key_title
            .as_deref()
            .or(ch.chat_title.as_deref())
            .map(|s| clean_single_line(s, 120))
            .unwrap_or_default();
        if !ch_title.is_empty() {
            cobj.insert("channelTitle".into(), json!(ch_title));
        }
        cobj.insert("channelDirect".into(), json!(ch.direct));
    }
    if ceiling != "full" {
        cobj.insert("ceiling".into(), json!(ceiling));
    }
    Some(Value::Object(cobj))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_bot(
    bot: &StoredBot,
    role_markdown: &str,
    role_hash: &str,
    memory_count: usize,
    today_count: usize,
    counts: BotWorkCounts,
    last_activity_at: Option<i64>,
    work_failed: bool,
    needed_chats: &HashSet<String>,
    handoffs: &[StoredHandoffView],
    now_ms: i64,
) -> Option<Value> {
    if bot.id.is_empty()
        || has_control(&bot.id)
        || !is_real_agent(&bot.agent_id)
        || (harness_of(&bot.agent_id) == "external" && bot.external.is_none())
    {
        return None;
    }
    let name_clean = clean_single_line(&bot.name, BOT_NAME_CHARS);
    let name = if name_clean.is_empty() {
        "Bot".to_owned()
    } else {
        name_clean
    };
    let handle = if is_bot_handle(&bot.handle) {
        bot.handle.as_str()
    } else {
        ""
    };
    let status = if counts.needs_you > 0 {
        "needs_you"
    } else if counts.active > 0 {
        "running"
    } else if bot.paused {
        "paused"
    } else {
        "idle"
    };

    // Project grants strictly without credentials.
    let mut project_grants = Vec::new();
    let mut folder_grants = Vec::new();
    let mut computer_grants = Vec::new();
    let mut ssh_grants = Vec::new();
    let mut mcp_tool_grants = Vec::new();
    let mut computer_grant_level: Option<&str> = None;
    let other_grant_count = 0usize;

    for grant in &bot.grants {
        match grant {
            StoredBotGrant::Project {
                host_id,
                host_name,
                path,
                name: gname,
                level,
            } => {
                if host_id
                    .as_deref()
                    .is_some_and(|h| h.is_empty() || has_control(h))
                    || path.is_empty()
                    || has_control(path)
                {
                    continue;
                }
                let display_name = gname
                    .as_deref()
                    .map(|n| clean_single_line(n, 120))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| folder_basename(path));
                project_grants.push(json!({
                    "hostId": host_id,
                    "hostName": host_name.as_deref().map(|h| clean_single_line(h, 120)).unwrap_or_default(),
                    "path": path,
                    "name": display_name,
                    "level": level,
                }));
            }
            StoredBotGrant::Folder {
                host_id,
                host_name,
                path,
                name: gname,
                level,
            } => {
                if host_id
                    .as_deref()
                    .is_some_and(|h| h.is_empty() || has_control(h))
                    || path.is_empty()
                    || has_control(path)
                {
                    continue;
                }
                let display_name = gname
                    .as_deref()
                    .map(|n| clean_single_line(n, 120))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| folder_basename(path));
                folder_grants.push(json!({
                    "hostId": host_id,
                    "hostName": host_name.as_deref().map(|h| clean_single_line(h, 120)).unwrap_or_default(),
                    "path": path,
                    "name": display_name,
                    "level": level,
                }));
            }
            StoredBotGrant::Computer {
                host_id,
                host_name,
                level,
            } => {
                if host_id
                    .as_deref()
                    .is_some_and(|h| h.is_empty() || has_control(h))
                {
                    continue;
                }
                if host_id.is_none() {
                    computer_grant_level = Some(level);
                }
                computer_grants.push(json!({
                    "hostId": host_id,
                    "hostName": host_name.as_deref().map(|h| clean_single_line(h, 120)).unwrap_or_default(),
                    "level": level,
                }));
            }
            StoredBotGrant::Ssh {
                server_id,
                name: gname,
                level,
            } => {
                if server_id.is_empty() || has_control(server_id) {
                    continue;
                }
                let held = bot.grant_holds.iter().any(|h| {
                    matches!(&h.target, StoredGrantHoldRef::Ssh { server_id: sid } if sid == server_id)
                });
                let display_name = gname
                    .as_deref()
                    .map(|n| clean_single_line(n, 120))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| server_id.clone());
                ssh_grants.push(json!({
                    "serverId": server_id,
                    "name": display_name,
                    "level": level,
                    "held": held,
                }));
            }
            StoredBotGrant::McpTool {
                server,
                tool,
                granted_at,
            } => {
                if !is_mcp_identifier(server) || !is_mcp_identifier(tool) {
                    continue;
                }
                mcp_tool_grants.push(json!({
                    "server": server,
                    "tool": tool,
                    "grantedAt": granted_at,
                }));
            }
        }
    }

    // Chat window (`BotChatViews::chatsOf`) + wire projection (`live-bots.ts`).
    let all_chats = bot_chats(
        &bot.chats,
        bot.main_session_id.as_deref(),
        bot.default_chat_id.as_deref(),
        bot.created_at,
    );
    let open_all: Vec<StoredBotChat> = all_chats.iter().filter(|c| !c.archived).cloned().collect();
    let archived_all: Vec<StoredBotChat> =
        all_chats.iter().filter(|c| c.archived).cloned().collect();
    let (newest_open, open_before) = page_of(&open_all, chat_cursor, None, BOT_VIEW_OPEN_CHATS);
    let (newest_archived, archived_before) =
        page_of(&archived_all, chat_cursor, None, BOT_VIEW_ARCHIVED_CHATS);
    let mut kept_ids: HashSet<String> = newest_open
        .into_iter()
        .chain(newest_archived)
        .map(|c| c.id)
        .collect();
    if let Some(first) = all_chats.first() {
        kept_ids.insert(first.id.clone());
    }
    let windowed: Vec<StoredBotChat> = all_chats
        .iter()
        .filter(|c| {
            kept_ids.contains(&c.id)
                || c.session_id
                    .as_deref()
                    .is_some_and(|sid| needed_chats.contains(sid))
        })
        .cloned()
        .collect();

    let view_chats = bot_chats(
        &windowed,
        bot.main_session_id.as_deref(),
        bot.default_chat_id.as_deref(),
        bot.created_at,
    );
    let default_chat = bot_default_chat(
        &view_chats,
        bot.main_session_id.as_deref(),
        bot.default_chat_id.as_deref(),
        bot.created_at,
    );
    let default_chat_id = default_chat.as_ref().map(|c| c.id.clone());

    let mut active_wire: Vec<(bool, i64, Value)> = Vec::new();
    let mut archived_wire: Vec<(i64, Value)> = Vec::new();
    let mut channel_chat_count = 0usize;

    for chat in &view_chats {
        if chat.id.is_empty() || has_control(&chat.id) {
            continue;
        }
        let is_channel = chat.kind == "channel";
        if is_channel && !chat.archived {
            channel_chat_count += 1;
        }
        let session_id = chat
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty() && !has_control(s));
        let is_default =
            !is_channel && !chat.archived && default_chat_id.as_deref() == Some(chat.id.as_str());
        let ceiling = if is_channel
            && let Some(ref ch) = chat.channel
            && !ch.direct
            && bot.grant_holds.iter().any(|h| {
                matches!(&h.target, StoredGrantHoldRef::Channel { channel_key } if channel_key == &ch.channel_key)
            }) {
            "read"
        } else {
            "full"
        };

        let mut cobj = Map::new();
        cobj.insert("id".into(), json!(chat.id));
        cobj.insert("kind".into(), json!(chat.kind));
        cobj.insert("sessionId".into(), json!(session_id));
        cobj.insert(
            "title".into(),
            json!(clean_single_line(&chat.title, BOT_CHAT_TITLE_CHARS)),
        );
        cobj.insert("isDefault".into(), json!(is_default));
        cobj.insert("archived".into(), json!(chat.archived));
        cobj.insert("level".into(), json!(chat.level));
        cobj.insert("createdAt".into(), json!(chat.created_at.max(0)));
        cobj.insert("updatedAt".into(), json!(chat.updated_at.max(0)));
        if is_channel && let Some(ref ch) = chat.channel {
            let ch_title = ch
                .key_title
                .as_deref()
                .or(ch.chat_title.as_deref())
                .map(|s| clean_single_line(s, 120))
                .unwrap_or_default();
            if !ch_title.is_empty() {
                cobj.insert("channelTitle".into(), json!(ch_title));
            }
            cobj.insert("channelDirect".into(), json!(ch.direct));
        }
        if ceiling != "full" {
            cobj.insert("ceiling".into(), json!(ceiling));
        }

        if chat.archived {
            archived_wire.push((chat.updated_at.max(0), Value::Object(cobj)));
        } else {
            active_wire.push((is_default, chat.updated_at.max(0), Value::Object(cobj)));
        }
    }

    active_wire.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    archived_wire.sort_by(|a, b| b.0.cmp(&a.0));
    let mut chats_json: Vec<Value> = active_wire
        .into_iter()
        .take(60)
        .map(|(_, _, v)| v)
        .collect();
    chats_json.extend(archived_wire.into_iter().take(30).map(|(_, v)| v));

    let chat_page = json!({
        "openTotal": open_all.len(),
        "openBefore": open_before.map(|c| json!({ "at": c.at, "id": c.id })),
        "archivedTotal": archived_all.len(),
        "archivedBefore": archived_before.map(|c| json!({ "at": c.at, "id": c.id })),
        "removed": [],
    });

    // Grant holds projection (`h_0`, `h_1`, ...).
    let mut grant_holds_json = Vec::new();
    for (idx, hold) in bot.grant_holds.iter().take(32).enumerate() {
        let hold_id = format!("h_{idx}");
        match &hold.target {
            StoredGrantHoldRef::Ssh { server_id } if !server_id.is_empty() => {
                let label = bot
                    .grants
                    .iter()
                    .find_map(|g| match g {
                        StoredBotGrant::Ssh {
                            server_id: sid,
                            name,
                            ..
                        } if sid == server_id => name
                            .as_deref()
                            .map(|n| clean_single_line(n, 80))
                            .filter(|n| !n.is_empty()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "SSH server".to_owned());
                grant_holds_json.push(json!({
                    "id": hold_id,
                    "kind": "ssh",
                    "label": label,
                    "was": hold.was,
                    "targetId": server_id,
                }));
            }
            StoredGrantHoldRef::Channel { channel_key } if !channel_key.is_empty() => {
                grant_holds_json.push(json!({
                    "id": hold_id,
                    "kind": "channel",
                    "label": "Channel",
                    "was": hold.was,
                }));
            }
            StoredGrantHoldRef::Webhook { webhook_id } if !webhook_id.is_empty() => {
                let label = bot
                    .webhooks_meta
                    .iter()
                    .find(|w| w.id == *webhook_id)
                    .map(|w| clean_single_line(&w.name, 80))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "Webhook".to_owned());
                grant_holds_json.push(json!({
                    "id": hold_id,
                    "kind": "webhook",
                    "label": label,
                    "was": hold.was,
                }));
            }
            _ => {}
        }
    }

    // Ended handoffs projection.
    let mut handoffs_json = Vec::new();
    for h in handoffs.iter().take(32) {
        if h.id.is_empty()
            || has_control(&h.id)
            || h.to_bot_id.is_empty()
            || has_control(&h.to_bot_id)
        {
            continue;
        }
        let from_bot_id = h
            .from_bot_id
            .as_deref()
            .filter(|s| !s.is_empty() && !has_control(s));
        let title = clean_single_line(&h.title, 180);
        let title = if title.is_empty() {
            "Handoff".to_owned()
        } else {
            title
        };
        handoffs_json.push(json!({
            "id": h.id,
            "fromBotId": from_bot_id,
            "toBotId": h.to_bot_id,
            "title": title,
            "status": h.status,
            "createdAt": h.created_at.max(0),
            "endedAt": h.ended_at.map(|t| t.max(0)),
        }));
    }

    let relocated_to = bot.relocated_to.as_ref().and_then(|rel| {
        if rel
            .host_id
            .as_deref()
            .is_some_and(|h| h.is_empty() || has_control(h))
        {
            return None;
        }
        let host_name = rel
            .host_name
            .as_deref()
            .map(|s| clean_single_line(s, 120))
            .filter(|s| !s.is_empty());
        Some(json!({
            "hostId": rel.host_id,
            "hostName": host_name,
            "movedAt": rel.at.max(0),
        }))
    });

    let created_by = bot.created_by.as_ref().map(|cb| {
        let kind = clean_single_line(&cb.kind, 40);
        let kind = if kind.is_empty() {
            "user".to_owned()
        } else {
            kind
        };
        let bot_id = cb
            .bot_id
            .as_deref()
            .filter(|s| !s.is_empty() && !has_control(s));
        let request = cb
            .request
            .as_deref()
            .map(|s| clean_single_line(s, 200))
            .filter(|s| !s.is_empty());
        json!({
            "kind": kind,
            "botId": bot_id,
            "request": request,
        })
    });

    let main_session_id = bot
        .main_session_id
        .as_deref()
        .filter(|s| !s.is_empty() && !has_control(s));
    let safe_role_hash = is_role_hash(role_hash).then_some(role_hash);
    let model = bot
        .model
        .as_deref()
        .map(|s| clean_single_line(s, 160))
        .filter(|s| !s.is_empty());
    let effort = bot
        .effort
        .as_deref()
        .map(|s| clean_single_line(s, 40))
        .filter(|s| !s.is_empty());

    let own_tools_json: Vec<Value> = bot
        .own_tools
        .iter()
        .take(200)
        .map(|item| {
            let tname = clean_single_line(&item.name, 120);
            let tname = if tname.is_empty() {
                item.id.clone()
            } else {
                tname
            };
            let mut m = Map::new();
            m.insert("kind".into(), json!(item.kind));
            m.insert("id".into(), json!(item.id));
            m.insert("name".into(), json!(tname));
            if let Some(ref title) = item.title
                && title != &item.name
            {
                m.insert("title".into(), json!(clean_single_line(title, 120)));
            }
            Value::Object(m)
        })
        .collect();

    let mut obj = Map::new();
    obj.insert("id".into(), json!(bot.id));
    obj.insert("name".into(), json!(name));
    obj.insert("handle".into(), json!(handle));
    obj.insert(
        "description".into(),
        json!(clean_single_line(&bot.description, BOT_DESCRIPTION_CHARS)),
    );
    obj.insert("avatar".into(), project_avatar(&bot.avatar, &name));
    obj.insert("agentId".into(), json!(bot.agent_id));
    if let Some(external) = &bot.external {
        let mut summary = json!({"provider": external.provider});
        if let Some(color) = external.color {
            summary["color"] = json!(color);
        }
        if external.receive_off {
            summary["receiveOff"] = json!(true);
        }
        obj.insert("external".into(), summary);
    }
    obj.insert("model".into(), json!(model));
    obj.insert("effort".into(), json!(effort));
    obj.insert("paused".into(), json!(bot.paused));
    obj.insert("status".into(), json!(status));
    obj.insert("unread".into(), json!(bot.unread || work_failed));
    obj.insert(
        "idleEligible".into(),
        json!(is_bot_idle_eligible(bot, last_activity_at, now_ms)),
    );
    obj.insert(
        "roleMarkdown".into(),
        json!(clean_multiline(role_markdown, BOT_ROLE_CHARS)),
    );
    obj.insert("roleHash".into(), json!(safe_role_hash));
    obj.insert(
        "roleChangedAt".into(),
        json!(bot.role_changed_at.map(|t| t.max(0))),
    );
    obj.insert("chatLevel".into(), json!(bot.chat_level));
    obj.insert("computerGrantLevel".into(), json!(computer_grant_level));
    obj.insert(
        "computerGrants".into(),
        Value::Array(
            computer_grants
                .into_iter()
                .take(MAX_COMPUTER_GRANTS)
                .collect(),
        ),
    );
    obj.insert(
        "projectGrants".into(),
        Value::Array(
            project_grants
                .into_iter()
                .take(MAX_PROJECT_GRANTS)
                .collect(),
        ),
    );
    obj.insert(
        "folderGrants".into(),
        Value::Array(folder_grants.into_iter().take(MAX_FOLDER_GRANTS).collect()),
    );
    obj.insert(
        "sshGrants".into(),
        Value::Array(ssh_grants.into_iter().take(MAX_SSH_GRANTS).collect()),
    );
    obj.insert(
        "mcpToolGrants".into(),
        Value::Array(
            mcp_tool_grants
                .into_iter()
                .take(MAX_MCP_TOOL_GRANTS)
                .collect(),
        ),
    );
    obj.insert("otherGrantCount".into(), json!(other_grant_count));
    obj.insert("mainSessionId".into(), json!(main_session_id));
    obj.insert("defaultChatId".into(), json!(default_chat_id));
    obj.insert("chats".into(), Value::Array(chats_json));
    obj.insert("chatPage".into(), chat_page);
    obj.insert("grantHolds".into(), Value::Array(grant_holds_json));
    obj.insert("grantAsks".into(), json!([]));
    obj.insert("handoffs".into(), Value::Array(handoffs_json));
    obj.insert("relocatedTo".into(), json!(relocated_to));
    obj.insert("createdBy".into(), json!(created_by));
    obj.insert("channelChatCount".into(), json!(channel_chat_count));
    obj.insert("channels".into(), json!([]));
    obj.insert("activeCount".into(), json!(counts.active));
    obj.insert("needsYouCount".into(), json!(counts.needs_you));
    obj.insert("pendingHostCount".into(), json!(counts.pending_host));
    obj.insert("todayCount".into(), json!(today_count));
    obj.insert("memoryCount".into(), json!(memory_count));
    obj.insert(
        "limits".into(),
        json!({
            "maxConcurrent": bot.limits.max_concurrent,
            "maxDaily": bot.limits.max_daily,
            "timeLimitMinutes": bot.limits.time_limit_minutes,
            "maxUnattendedRounds": bot.limits.max_unattended_rounds,
            "inactivityLimitMinutes": bot.limits.inactivity_limit_minutes,
        }),
    );
    obj.insert(
        "notify".into(),
        json!({
            "waiting": bot.notify.waiting,
            "done": bot.notify.done,
            "failed": bot.notify.failed,
        }),
    );
    obj.insert(
        "collab".into(),
        json!({
            "acceptHandoffs": bot.collab.accept_handoffs,
            "private": bot.collab.private,
            "exceptions": bot.collab.exceptions,
        }),
    );
    obj.insert(
        "showWorkInProjects".into(),
        json!(bot.show_work_in_projects),
    );
    obj.insert("syncMode".into(), json!(bot.sync_mode));
    if !own_tools_json.is_empty() {
        obj.insert("ownTools".into(), Value::Array(own_tools_json));
    }
    if !bot.installed_tools {
        obj.insert("useInstalledTools".into(), json!(false));
    }
    obj.insert(
        "lastActivityAt".into(),
        json!(last_activity_at.map(|t| t.max(0))),
    );
    obj.insert("createdAt".into(), json!(bot.created_at.max(0)));
    obj.insert("updatedAt".into(), json!(bot.updated_at.max(0)));

    Some(Value::Object(obj))
}

fn classify_request_error_kind(req: &StoredBotRequest) -> Option<&'static str> {
    if req.status == "approval_timeout" {
        return Some("timeout");
    }
    if req.status == "expired" {
        return Some("expired");
    }
    if req.status != "failed" {
        return None;
    }
    let clipped = req
        .error
        .as_deref()
        .map(|e| clip_client_text(e, CLIENT_ERROR_PREVIEW_CHARS))
        .unwrap_or_default();
    if SESSION_LOST_RE.is_match(&clipped) || req.session_id.is_none() {
        return Some("session_lost");
    }
    if USAGE_LIMIT_RE.is_match(&clipped) {
        return Some("usage_limit");
    }
    if WORKTREE_RE.is_match(&clipped) {
        return Some("worktree");
    }
    if AUTH_RE.is_match(&clipped) {
        return Some("auth");
    }
    if API_RE.is_match(&clipped) {
        return Some("api");
    }
    if TIMEOUT_RE.is_match(&clipped) {
        return Some("timeout");
    }
    Some("failed")
}

pub(crate) fn project_request(req: &StoredBotRequest) -> Option<Value> {
    if req.id.is_empty()
        || has_control(&req.id)
        || req.bot_id.is_empty()
        || has_control(&req.bot_id)
        || !is_real_agent(&req.agent_id)
    {
        return None;
    }
    let status = match req.status.as_str() {
        "received" | "queued" | "waiting_host" | "running" | "waiting_user"
        | "approval_timeout" | "delivered" | "failed" | "cancelled" | "expired" => {
            req.status.as_str()
        }
        _ => "failed",
    };
    let source_kind = match req.source_kind.as_str() {
        "main" | "mention" | "handoff" | "channel" | "routine" | "webhook" => {
            req.source_kind.as_str()
        }
        _ => "main",
    };
    let remote_host = req.target_host_id.is_some();
    let error_kind = classify_request_error_kind(req);
    let session_id = if !remote_host && error_kind != Some("session_lost") {
        req.session_id
            .as_deref()
            .filter(|s| !s.is_empty() && !has_control(s))
    } else {
        None
    };
    let source_session_id = req
        .source_session_id
        .as_deref()
        .filter(|s| !s.is_empty() && !has_control(s));
    let escalated_session_id = req
        .escalated_session_id
        .as_deref()
        .filter(|s| !s.is_empty() && !has_control(s));

    let title = clean_single_line(&req.title, 180);
    let title = if title.is_empty() {
        "Work".to_owned()
    } else {
        title
    };
    let project_name = {
        let cleaned = clean_single_line(&req.project_name, 120);
        if !cleaned.is_empty() {
            cleaned
        } else if req.workspace {
            String::new()
        } else {
            folder_basename(&req.project_path)
        }
    };
    let summary = req.summary.as_deref().and_then(|s| {
        let preview = clip_client_text(s, CLIENT_SUMMARY_PREVIEW_CHARS);
        let cleaned = clean_multiline(&preview, MAX_SUMMARY_CHARS);
        let trimmed = cleaned.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    });

    Some(json!({
        "id": req.id,
        "botId": req.bot_id,
        "title": title,
        "status": status,
        "sourceKind": source_kind,
        "projectName": project_name,
        "workspace": req.workspace,
        "extraFolder": req.extra_folder,
        "remoteHost": remote_host,
        "agentId": req.agent_id,
        "level": req.level,
        "sessionId": session_id,
        "sourceSessionId": source_session_id,
        "escalatedSessionId": escalated_session_id,
        "summary": summary,
        "errorKind": error_kind,
        "createdAt": req.created_at.max(0),
        "updatedAt": req.updated_at.max(0),
        "startedAt": req.started_at.map(|t| t.max(0)),
        "endedAt": req.ended_at.map(|t| t.max(0)),
        "archived": req.archived_at.is_some(),
    }))
}
