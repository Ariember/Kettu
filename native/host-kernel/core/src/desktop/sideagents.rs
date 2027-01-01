//! Native desktop `sideagents` service core matching
//! `native/desktop/preview/live-sideagents.ts`, `native/desktop/preview/side.ts`,
//! `src/agent-host/sessions/side-questions.ts`, `src/agent-host/sessions.ts`,
//! and `src/agent-host/acp/hidden-sessions.ts`.
//!
//! Validates row requests, enforces session eligibility against persisted profile
//! state without spawning CLIs or touching credentials, filters light side-chat
//! agents using read-only agent detection and version rules, and projects strict
//! allowlisted wire payloads with secret redaction.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::{
    self,
    catalog::{harness_of, is_agent_id},
};
use crate::desktop::files::redact_log_text;

pub const MAX_SIDE_AGENTS: usize = 64;
pub const MAX_AGENT_NAME_CHARS: usize = 120;
pub const SIDE_QUEUE_MAX: usize = 20;

const MAX_SIDE_ID_BYTES: usize = 256;
const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_AGENTS_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SESSIONS: usize = 20_000;
const SESSIONS_VERSION: u64 = 1;
const RUNNING_SESSIONS_VERSION: u64 = 1;
const AGENTS_CACHE_VERSION: u64 = 1;
const MAX_INIT_VERSION_CHARS: usize = 128;

// Keep in sync with `AGY_CLEAN_MIN_VERSION` and `JUNIE_USAGE_VERSION`.
const AGY_CLEAN_MIN_VERSION: &str = "1.5.19";
const JUNIE_USAGE_VERSION: &str = "26.10.27 (3893.5)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideagentsRequest<'a> {
    List,
    Steer { entry: &'a str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundSession {
    pub session_id: String,
    pub own_agent_id: String,
    pub effective_origin: String,
}

impl BoundSession {
    pub fn is_user_session(&self) -> bool {
        self.effective_origin == "user"
    }
}

/// Returns whether `agent_id` is a valid non-fake agent id for live side chat.
pub fn is_allowed_side_agent(agent_id: &str) -> bool {
    is_agent_id(agent_id) && harness_of(agent_id) != "fake-agent"
}

/// Matches `sideIdentifier` in `native/desktop/preview/side.ts`.
pub fn is_valid_side_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SIDE_ID_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        && redact_log_text(value) == value
}

/// Strictly validates an incoming `sideagents` service request payload.
pub fn parse_request(data: &Value) -> Result<SideagentsRequest<'_>, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    match obj.get("action").and_then(Value::as_str) {
        Some("list") => {
            if obj.keys().any(|k| k != "action") {
                return Err("unexpected_field");
            }
            Ok(SideagentsRequest::List)
        }
        Some("steer") => {
            if obj.keys().any(|k| k != "action" && k != "entry") {
                return Err("unexpected_field");
            }
            let entry = obj
                .get("entry")
                .and_then(Value::as_str)
                .filter(|s| is_valid_side_identifier(s))
                .ok_or("invalid_entry")?;
            Ok(SideagentsRequest::Steer { entry })
        }
        _ => Err("invalid_request"),
    }
}

/// Redacts secrets, strips ASCII control characters, collapses whitespace, and
/// truncates to `MAX_AGENT_NAME_CHARS` UTF-16 code units matching `live-sideagents.ts`.
pub fn sanitize_agent_name(raw: Option<&str>, fallback: &str) -> String {
    let Some(raw) = raw else {
        return fallback.to_owned();
    };
    let redacted = redact_log_text(raw);
    let mut cleaned = String::with_capacity(redacted.len().min(MAX_AGENT_NAME_CHARS));
    let mut pending_space = false;
    for ch in redacted.chars() {
        let code = ch as u32;
        if code <= 0x1f || code == 0x7f {
            continue;
        }
        if ch.is_whitespace() {
            if !cleaned.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(ch);
    }
    if cleaned.is_empty() {
        return fallback.to_owned();
    }
    if cleaned.encode_utf16().count() <= MAX_AGENT_NAME_CHARS {
        return cleaned;
    }
    let mut truncated = String::new();
    let mut units = 0usize;
    let limit = MAX_AGENT_NAME_CHARS.saturating_sub(1);
    for ch in cleaned.chars() {
        let width = ch.len_utf16();
        if units + width > limit {
            break;
        }
        truncated.push(ch);
        units += width;
    }
    truncated.push('\u{2026}');
    truncated
}

/// Matches `answersForOthers` in `src/agent-host/side-chat.ts` and
/// `removesHiddenSessionsForVersion` in `src/agent-host/acp/hidden-sessions.ts`.
pub fn answers_for_others(agent_id: &str, version: Option<&str>) -> bool {
    if !is_allowed_side_agent(agent_id) {
        return false;
    }
    match harness_of(agent_id) {
        "claude-code" | "codex" | "opencode" | "pi" => true,
        "antigravity" => match version {
            None => true,
            Some(ver) => compare_semver_versions(ver, AGY_CLEAN_MIN_VERSION).is_ge(),
        },
        "junie" => match version {
            None => true,
            Some(ver) => ver == JUNIE_USAGE_VERSION,
        },
        _ => false,
    }
}

/// Projects raw `(agent_id, name)` pairs onto strict allowlisted `{ agentId, name }`
/// wire objects, excluding `own_agent_id`, fake/invalid agents, and duplicates.
pub fn project_side_agents<'a>(
    raw_agents: &[(&'a str, Option<&'a str>)],
    own_agent_id: &str,
) -> Vec<Value> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut projected = Vec::new();
    for &(agent_id, raw_name) in raw_agents {
        if !is_allowed_side_agent(agent_id) || agent_id == own_agent_id || !seen.insert(agent_id) {
            continue;
        }
        let mut item = Map::with_capacity(2);
        item.insert("agentId".to_owned(), Value::String(agent_id.to_owned()));
        item.insert(
            "name".to_owned(),
            Value::String(sanitize_agent_name(raw_name, agent_id)),
        );
        projected.push(Value::Object(item));
        if projected.len() >= MAX_SIDE_AGENTS {
            break;
        }
    }
    projected
}

/// Verifies that `bound_session` resolves to an active, non-archived, non-child,
/// non-fake persisted session in `<profile>/state/sessions.json`.
pub fn resolve_bound_session(
    profile: &Path,
    bound_session: Option<&str>,
) -> Result<BoundSession, &'static str> {
    let Some(session_id) = bound_session.filter(|s| !s.is_empty()) else {
        return Err("session_not_started");
    };
    if !is_valid_store_session_id(session_id) {
        return Err("needs_host");
    }

    let Some(profile_meta) = probe_profile_dir(profile)? else {
        return Err("session_closed");
    };
    if !profile_meta.is_dir() {
        return Err("needs_host");
    }

    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Err("session_closed");
    };
    if !state_meta.is_dir() {
        return Err("needs_host");
    }

    if probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some() {
        return Err("needs_host");
    }
    check_running_sessions_idle(profile)?;

    let Some(raw_sessions) = read_safe_json_rel(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Err("session_closed");
    };

    let obj = raw_sessions.as_object().ok_or("needs_host")?;
    if obj.get("version").and_then(Value::as_u64) != Some(SESSIONS_VERSION) {
        return Err("needs_host");
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if list.len() > MAX_SESSIONS {
        return Err("needs_host");
    }

    let mut seen_ids = HashSet::with_capacity(list.len());
    let mut matched: Option<&Map<String, Value>> = None;
    for item in list {
        let rec = item.as_object().ok_or("needs_host")?;
        let id = rec.get("id").and_then(Value::as_str).ok_or("needs_host")?;
        if id.is_empty() || !seen_ids.insert(id) {
            return Err("needs_host");
        }
        if id == session_id {
            matched = Some(rec);
        }
    }

    let rec = matched.ok_or("session_closed")?;

    // Internal side sessions are never listed in the desktop session directory.
    if rec
        .get("side")
        .and_then(Value::as_object)
        .and_then(|s| s.get("of"))
        .and_then(Value::as_str)
        .is_some_and(|of| !of.is_empty())
    {
        return Err("session_not_started");
    }

    if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
        return Err("session_closed");
    }

    match rec.get("parentId") {
        None | Some(Value::Null) => {}
        Some(Value::String(_)) => return Err("operation_restricted"),
        Some(_) => return Err("needs_host"),
    }

    let raw_origin = rec
        .get("origin")
        .and_then(Value::as_str)
        .ok_or("needs_host")?;
    if !matches!(
        raw_origin,
        "user" | "subagent" | "routine" | "task" | "bot_main" | "bot_work"
    ) {
        return Err("needs_host");
    }
    if raw_origin == "subagent" {
        return Err("operation_restricted");
    }

    let agent_id = rec
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("needs_host")?;
    if !is_allowed_side_agent(agent_id) {
        return Err("operation_restricted");
    }

    if rec
        .get("carry")
        .and_then(Value::as_object)
        .and_then(|c| c.get("entryId"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return Err("needs_host");
    }

    let has_task_ref = rec.get("task").and_then(Value::as_object).is_some_and(|t| {
        t.get("taskId").and_then(Value::as_str).is_some()
            && t.get("stepId").and_then(Value::as_str).is_some()
            && t.get("roundId").and_then(Value::as_str).is_some()
    });
    let effective_origin = if raw_origin == "user" && has_task_ref {
        "task"
    } else {
        raw_origin
    };

    Ok(BoundSession {
        session_id: session_id.to_owned(),
        own_agent_id: agent_id.to_owned(),
        effective_origin: effective_origin.to_owned(),
    })
}

/// Builds the wire `{ action: "list", ownAgentId, agents }` reply for an already
/// verified `BoundSession`, using read-only desktop agent detection and caches.
pub fn list_agents_for_bound(
    profile: &Path,
    registered_settings: &Value,
    bound: &BoundSession,
) -> Result<Value, &'static str> {
    let frame = agents::agents(profile, registered_settings)?;
    let raw_agents = frame
        .get("agents")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;

    let needs_versions = raw_agents.iter().any(|item| {
        item.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| matches!(harness_of(id), "antigravity" | "junie"))
    });

    let init_versions = if needs_versions {
        read_cached_init_versions(profile)
    } else {
        HashMap::new()
    };
    let overview_versions = if needs_versions {
        read_overview_versions(profile, registered_settings)
    } else {
        HashMap::new()
    };

    let mut candidates: Vec<(&str, Option<&str>)> = Vec::with_capacity(raw_agents.len());
    for item in raw_agents {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let state = obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("missing");
        if matches!(
            state,
            "missing" | "unavailable" | "not-installed" | "node-missing" | "node-outdated"
        ) {
            continue;
        }
        let version = overview_versions
            .get(id)
            .map(String::as_str)
            .or_else(|| init_versions.get(id).map(String::as_str));
        if !answers_for_others(id, version) {
            continue;
        }
        let name = obj.get("name").and_then(Value::as_str);
        candidates.push((id, name));
    }

    let projected = project_side_agents(&candidates, &bound.own_agent_id);
    Ok(json!({
        "action": "list",
        "ownAgentId": bound.own_agent_id,
        "agents": projected,
    }))
}

/// Resolves `bound_session` and lists its allowed side-chat agents.
pub fn list_agents(
    profile: &Path,
    registered_settings: &Value,
    bound_session: Option<&str>,
) -> Result<Value, &'static str> {
    let bound = resolve_bound_session(profile, bound_session)?;
    list_agents_for_bound(profile, registered_settings, &bound)
}

// ---------------------------------------------------------------------------
// Semver comparison matching `src/agent-host/versions.ts::compareVersions`
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum PrereleasePart<'a> {
    Num(u64),
    Str(&'a str),
}

struct Semver<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<PrereleasePart<'a>>,
}

fn parse_no_leading_zero(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    let val = s.parse::<u64>().ok()?;
    (val <= 9_007_199_254_740_991).then_some(val)
}

fn parse_semver(raw: &str) -> Option<Semver<'_>> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if stripped.is_empty() || stripped.len() > 256 {
        return None;
    }
    let (without_build, build) = match stripped.split_once('+') {
        Some((head, b)) => (head, Some(b)),
        None => (stripped, None),
    };
    if let Some(b) = build {
        if b.is_empty()
            || b.split('.').any(|seg| {
                seg.is_empty()
                    || !seg
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
            })
        {
            return None;
        }
    }
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_no_leading_zero(parts.next()?)?;
    let minor = parse_no_leading_zero(parts.next()?)?;
    let patch = parse_no_leading_zero(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let mut prerelease = Vec::new();
    if let Some(p) = pre {
        if p.is_empty() {
            return None;
        }
        for seg in p.split('.') {
            if seg.is_empty()
                || !seg
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
            {
                return None;
            }
            if seg.bytes().all(|ch| ch.is_ascii_digit()) {
                prerelease.push(PrereleasePart::Num(parse_no_leading_zero(seg)?));
            } else {
                prerelease.push(PrereleasePart::Str(seg));
            }
        }
    }
    Some(Semver {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn compare_semver_versions(a: &str, b: &str) -> Ordering {
    match (parse_semver(a), parse_semver(b)) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (Some(x), Some(y)) => x
            .major
            .cmp(&y.major)
            .then_with(|| x.minor.cmp(&y.minor))
            .then_with(|| x.patch.cmp(&y.patch))
            .then_with(|| compare_prerelease(&x.prerelease, &y.prerelease)),
    }
}

fn compare_prerelease(a: &[PrereleasePart<'_>], b: &[PrereleasePart<'_>]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = match (x, y) {
            (PrereleasePart::Num(xn), PrereleasePart::Num(yn)) => xn.cmp(yn),
            (PrereleasePart::Num(_), PrereleasePart::Str(_)) => Ordering::Less,
            (PrereleasePart::Str(_), PrereleasePart::Num(_)) => Ordering::Greater,
            (PrereleasePart::Str(xs), PrereleasePart::Str(ys)) => xs.cmp(ys),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

// ---------------------------------------------------------------------------
// Symlink/junction-safe profile file helpers
// ---------------------------------------------------------------------------

fn is_valid_store_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SIDE_ID_BYTES
        && !value.chars().any(char::is_control)
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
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

fn probe_profile_dir(profile: &Path) -> Result<Option<fs::Metadata>, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("needs_host");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("needs_host");
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err("needs_host"),
    }
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(std::path::PathBuf, fs::Metadata)>, &'static str> {
    let Some(profile_meta) = probe_profile_dir(profile)? else {
        return Ok(None);
    };
    if !profile_meta.is_dir() {
        return Err("needs_host");
    }
    let mut current = profile.to_path_buf();
    let mut last_meta = None;
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains(['/', '\\', '\0']) {
            return Err("needs_host");
        }
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("needs_host");
                }
                if idx + 1 < segments.len() && !meta.is_dir() {
                    return Err("needs_host");
                }
                last_meta = Some(meta);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("needs_host"),
        }
    }
    Ok(last_meta.map(|meta| (current, meta)))
}

fn read_safe_json_rel(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err("needs_host");
    }
    let file = File::open(&path).map_err(|_| "needs_host")?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "needs_host")?;
    if buf.len() > max_bytes {
        return Err("needs_host");
    }
    serde_json::from_slice::<Value>(&buf)
        .map(Some)
        .map_err(|_| "needs_host")
}

fn check_running_sessions_idle(profile: &Path) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw.as_object().ok_or("needs_host")?;
    if obj.get("version").and_then(Value::as_u64) != Some(RUNNING_SESSIONS_VERSION) {
        return Err("needs_host");
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if !sessions.is_empty() {
        return Err("needs_host");
    }
    Ok(())
}

fn read_cached_init_versions(profile: &Path) -> HashMap<String, String> {
    let Ok(Some(raw)) =
        read_safe_json_rel(profile, &["state", "agents.json"], MAX_AGENTS_CACHE_BYTES)
    else {
        return HashMap::new();
    };
    let Some(obj) = raw.as_object() else {
        return HashMap::new();
    };
    if obj.get("version").and_then(Value::as_u64) != Some(AGENTS_CACHE_VERSION) {
        return HashMap::new();
    }
    let Some(agents_map) = obj.get("agents").and_then(Value::as_object) else {
        return HashMap::new();
    };
    let mut versions = HashMap::new();
    for (id, entry) in agents_map {
        if !is_agent_id(id) {
            continue;
        }
        if let Some(ver) = entry
            .get("init")
            .and_then(Value::as_object)
            .and_then(|init| init.get("version"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= MAX_INIT_VERSION_CHARS
                    && !v.chars().any(char::is_control)
            })
        {
            versions.insert(id.clone(), ver.to_owned());
        }
    }
    versions
}

fn read_overview_versions(profile: &Path, registered_settings: &Value) -> HashMap<String, String> {
    let Some(overview) = agents::overview(profile, registered_settings) else {
        return HashMap::new();
    };
    let Some(list) = overview.get("agents").and_then(Value::as_array) else {
        return HashMap::new();
    };
    let mut versions = HashMap::new();
    for item in list {
        if let (Some(id), Some(ver)) = (
            item.get("id").and_then(Value::as_str),
            item.get("version").and_then(Value::as_str),
        ) {
            let trimmed = ver.trim();
            if !trimmed.is_empty() {
                versions.insert(id.to_owned(), trimmed.to_owned());
            }
        }
    }
    versions
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET_TOKEN: &str = "sk-sideagents-canary-secret-1234567890abcdef";
    const SECRET_GH: &str = "ghp_SideAgentsSecretCanary9876543210";

    fn write_json(path: &Path, value: &Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, serde_json::to_vec(value).expect("serialize json")).expect("write json");
    }

    fn make_stub_exe(dir: &Path, name: &str) -> std::path::PathBuf {
        let filename = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let path = dir.join(filename);
        fs::write(&path, b"stub").expect("write stub exe");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod");
        }
        path
    }

    fn session_record(id: &str, agent_id: &str, origin: &str) -> Value {
        json!({
            "id": id,
            "agentId": agent_id,
            "origin": origin,
            "projectPath": "/workspace/repo",
            "createdAt": 1_700_000_000_000i64,
            "updatedAt": 1_700_000_001_000i64,
            "archivedAt": null,
            "parentId": null
        })
    }

    #[test]
    fn parses_requests_strictly_and_rejects_invalid_entries_and_extra_fields() {
        assert_eq!(
            parse_request(&json!({"action": "list"})),
            Ok(SideagentsRequest::List)
        );
        assert_eq!(
            parse_request(&json!({"action": "steer", "entry": "q-1_ok.2"})),
            Ok(SideagentsRequest::Steer { entry: "q-1_ok.2" })
        );

        for bad in [
            json!(null),
            json!("list"),
            json!({}),
            json!({"action": "ask", "question": "hi"}),
        ] {
            assert_eq!(parse_request(&bad), Err("invalid_request"));
        }

        for extra in [
            json!({"action": "list", "sessionId": "sess-1"}),
            json!({"action": "list", "agentId": "claude-code"}),
            json!({"action": "steer", "entry": "q-1", "sessionId": "sess-1"}),
            json!({"action": "steer", "entry": "q-1", "model": "gpt-5"}),
        ] {
            assert_eq!(parse_request(&extra), Err("unexpected_field"));
        }

        let too_long = "a".repeat(257);
        for bad_entry in [
            json!({"action": "steer"}),
            json!({"action": "steer", "entry": 42}),
            json!({"action": "steer", "entry": ""}),
            json!({"action": "steer", "entry": "../bad"}),
            json!({"action": "steer", "entry": "has space"}),
            json!({"action": "steer", "entry": too_long}),
            json!({"action": "steer", "entry": SECRET_TOKEN}),
        ] {
            assert_eq!(parse_request(&bad_entry), Err("invalid_entry"));
        }
    }

    #[test]
    fn sanitizes_names_and_projects_strict_whitelist_without_secrets() {
        let dirty_claude = format!("Claude Code {SECRET_TOKEN}");
        let raw: Vec<(&str, Option<&str>)> = vec![
            ("claude-code", Some(dirty_claude.as_str())),
            ("claude-code", Some("Duplicate Claude")),
            ("opencode", Some("OpenCode\x07\n  CLI")),
            ("codex", Some("Own agent should be filtered")),
            ("fake-agent", Some("Fake should be filtered")),
            ("not-a-real-agent", Some("Unknown harness")),
            ("pi", Some("   \x00\x07  ")),
        ];

        let projected = project_side_agents(&raw, "codex");
        assert_eq!(projected.len(), 3);
        assert_eq!(projected[0]["agentId"], "claude-code");
        assert_eq!(projected[1]["agentId"], "opencode");
        assert_eq!(projected[1]["name"], "OpenCode CLI");
        assert_eq!(projected[2]["agentId"], "pi");
        assert_eq!(projected[2]["name"], "pi");

        for entry in &projected {
            let mut keys: Vec<&str> = entry
                .as_object()
                .expect("object")
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(keys, vec!["agentId", "name"]);
        }

        let serialized = serde_json::to_string(&projected).expect("json");
        assert!(!serialized.contains(SECRET_TOKEN));
        assert!(!serialized.contains(SECRET_GH));
        assert!(!serialized.contains("fake-agent"));

        // Truncation respects UTF-16 code units without splitting astral characters.
        let long_ascii = "x".repeat(140);
        let trunc = sanitize_agent_name(Some(&long_ascii), "fallback");
        assert_eq!(trunc.encode_utf16().count(), MAX_AGENT_NAME_CHARS);
        assert!(trunc.ends_with('\u{2026}'));

        let astral = format!("{}{}", "a".repeat(118), "\u{1F680}\u{1F680}");
        let astral_trunc = sanitize_agent_name(Some(&astral), "fallback");
        assert!(astral_trunc.encode_utf16().count() <= MAX_AGENT_NAME_CHARS);
        assert!(astral_trunc.ends_with('\u{2026}'));
    }

    #[test]
    fn enforces_hidden_session_version_rules_for_answers_for_others() {
        for always in ["claude-code", "codex", "opencode", "pi", "codex~work"] {
            assert!(answers_for_others(always, None));
            assert!(answers_for_others(always, Some("0.0.1")));
        }

        assert!(answers_for_others("antigravity", None));
        assert!(answers_for_others("antigravity", Some("1.5.19")));
        assert!(answers_for_others("antigravity", Some("v1.5.20")));
        assert!(!answers_for_others("antigravity", Some("1.5.18")));
        assert!(!answers_for_others("antigravity", Some("1.5.19-beta.1")));
        assert!(!answers_for_others("antigravity", Some("not-a-version")));

        assert!(answers_for_others("junie", None));
        assert!(answers_for_others("junie", Some("26.10.27 (3893.5)")));
        assert!(!answers_for_others("junie", Some("26.10.28 (3900.0)")));

        for unsupported in [
            "codebuddy",
            "devin",
            "copilot",
            "gemini",
            "fake-agent",
            "external~muse-0123456789ab",
            "unknown-agent",
        ] {
            assert!(!answers_for_others(unsupported, None));
        }
    }

    #[test]
    fn enforces_session_eligibility_and_fail_closed_rules() {
        let dir = tempfile::tempdir().expect("tempdir");
        let profile = dir.path();

        let mut archived = session_record("sess-archived", "codex", "user");
        archived["archivedAt"] = json!(1_700_000_002_000i64);

        let mut child = session_record("sess-child", "codex", "user");
        child["parentId"] = json!("sess-user");

        let mut side = session_record("sess-side", "codex", "user");
        side["side"] = json!({"of": "sess-user"});

        let mut task_user = session_record("sess-task", "codex", "user");
        task_user["task"] = json!({"taskId": "t1", "stepId": "s1", "roundId": "r1"});

        let mut carry = session_record("sess-carry", "codex", "user");
        carry["carry"] = json!({"entryId": "e-1"});

        write_json(
            &profile.join("state/sessions.json"),
            &json!({
                "version": 1,
                "sessions": [
                    session_record("sess-user", "codex", "user"),
                    archived,
                    child,
                    session_record("sess-subagent", "codex", "subagent"),
                    session_record("sess-fake", "fake-agent", "user"),
                    side,
                    task_user,
                    carry,
                ]
            }),
        );

        assert_eq!(
            resolve_bound_session(profile, None),
            Err("session_not_started")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("missing")),
            Err("session_closed")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-archived")),
            Err("session_closed")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-side")),
            Err("session_not_started")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-child")),
            Err("operation_restricted")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-subagent")),
            Err("operation_restricted")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-fake")),
            Err("operation_restricted")
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-carry")),
            Err("needs_host")
        );

        let user = resolve_bound_session(profile, Some("sess-user")).expect("user session");
        assert_eq!(user.own_agent_id, "codex");
        assert!(user.is_user_session());

        let task = resolve_bound_session(profile, Some("sess-task")).expect("task session");
        assert!(!task.is_user_session());

        write_json(
            &profile.join("state/running-sessions.json"),
            &json!({"version": 1, "sessions": ["sess-user"]}),
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-user")),
            Err("needs_host")
        );
    }

    #[test]
    fn lists_installed_light_agents_and_surfaces_provider_errors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let profile = dir.path().join("profile");
        let bins = dir.path().join("bins");
        fs::create_dir_all(&bins).expect("bins dir");

        let codex_exe = make_stub_exe(&bins, "codex");
        let opencode_exe = make_stub_exe(&bins, "opencode");
        let agy_exe = make_stub_exe(&bins, "agy");
        let copilot_exe = make_stub_exe(&bins, "copilot");
        let missing_pi = bins.join("missing-pi.exe");

        write_json(
            &profile.join("state/sessions.json"),
            &json!({
                "version": 1,
                "sessions": [session_record("sess-1", "codex", "user")]
            }),
        );
        write_json(
            &profile.join("state/agents.json"),
            &json!({
                "version": 1,
                "agents": {
                    "antigravity": { "init": { "version": "1.5.18" } }
                }
            }),
        );

        let settings = json!({
            "version": 1,
            "agents": {
                "codex": { "enabled": true, "binaryPath": codex_exe },
                "opencode": { "enabled": true, "binaryPath": opencode_exe, "name": "OpenCode CLI" },
                "pi": { "enabled": true, "binaryPath": missing_pi },
                "antigravity": { "enabled": true, "binaryPath": agy_exe },
                "copilot": { "enabled": true, "binaryPath": copilot_exe }
            }
        });

        let listed = list_agents(&profile, &settings, Some("sess-1")).expect("list succeeds");
        assert_eq!(listed["action"], "list");
        assert_eq!(listed["ownAgentId"], "codex");
        assert_eq!(
            listed["agents"],
            json!([{ "agentId": "opencode", "name": "OpenCode CLI" }])
        );

        // Upgrading cached Antigravity version to 1.5.19 makes it eligible.
        write_json(
            &profile.join("state/agents.json"),
            &json!({
                "version": 1,
                "agents": {
                    "antigravity": { "init": { "version": "1.5.19" } }
                }
            }),
        );
        let with_agy = list_agents(&profile, &settings, Some("sess-1")).expect("list with agy");
        let ids: Vec<&str> = with_agy["agents"]
            .as_array()
            .expect("agents array")
            .iter()
            .filter_map(|a| a["agentId"].as_str())
            .collect();
        assert_eq!(ids, vec!["opencode", "antigravity"]);

        // Official disabled with custom bindings must fail closed with needs_host, never empty list.
        write_json(
            &profile.join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "agents": {
                    "opencode": {
                        "officialDisabled": true,
                        "bindings": [{ "providerId": "custom-1" }]
                    }
                }
            }),
        );
        assert_eq!(
            list_agents(&profile, &settings, Some("sess-1")),
            Err("needs_host")
        );
    }
}
