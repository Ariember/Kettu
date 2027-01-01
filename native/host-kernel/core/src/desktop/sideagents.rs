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
use std::path::{Path, PathBuf};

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
const AGENT_PROVIDERS_VERSION: u64 = 1;
const PROVIDERS_VERSION: u64 = 1;
const SETTINGS_VERSION: u64 = 1;
const AGENT_REGISTRATION_VERSION: u64 = 1;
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
    resolve_bound_session_record(profile, bound_session).map(|(bound, _)| bound)
}

/// Resolves `bound_session` and returns both the verified `BoundSession` and its
/// parsed `sessions.json` record in a single safe read.
pub(crate) fn resolve_bound_session_record(
    profile: &Path,
    bound_session: Option<&str>,
) -> Result<(BoundSession, Map<String, Value>), &'static str> {
    let Some(session_id) = bound_session.filter(|s| !s.is_empty()) else {
        return Err("session_not_started");
    };
    if !is_valid_store_session_id(session_id) {
        return Err("invalid_session_id");
    }

    let Some(profile_meta) = probe_profile_dir(profile)? else {
        return Err("session_closed");
    };
    if !profile_meta.is_dir() {
        return Err("invalid_path");
    }

    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Err("session_closed");
    };
    if !state_meta.is_dir() {
        return Err("invalid_path");
    }

    if probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some() {
        return Err("invalid_json");
    }
    check_running_sessions_for(profile, session_id)?;

    let Some(raw_sessions) = read_safe_json_rel(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Err("session_closed");
    };

    let obj = raw_sessions.as_object().ok_or("invalid_json")?;
    if obj.get("version").and_then(Value::as_u64) != Some(SESSIONS_VERSION) {
        return Err("unsupported_version");
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("invalid_json")?;
    if list.len() > MAX_SESSIONS {
        return Err("invalid_json");
    }

    let mut seen_ids = HashSet::with_capacity(list.len());
    let mut matched: Option<&Map<String, Value>> = None;
    for item in list {
        let rec = item.as_object().ok_or("invalid_json")?;
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("invalid_json")?;
        if !seen_ids.insert(id) {
            return Err("conflict");
        }
        if id == session_id {
            matched = Some(rec);
        }
    }

    let rec = matched.ok_or("session_closed")?;

    // Internal side sessions are kept private and never exposed as active desktop sessions.
    check_record_not_hidden_side(rec)?;

    if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
        return Err("session_closed");
    }

    match rec.get("parentId") {
        None | Some(Value::Null) => {}
        Some(Value::String(_)) => return Err("operation_restricted"),
        Some(_) => return Err("invalid_json"),
    }

    let raw_origin = rec
        .get("origin")
        .and_then(Value::as_str)
        .ok_or("invalid_json")?;
    if !matches!(
        raw_origin,
        "user" | "subagent" | "routine" | "task" | "bot_main" | "bot_work"
    ) {
        return Err("invalid_json");
    }
    if raw_origin == "subagent" {
        return Err("operation_restricted");
    }

    let agent_id = rec
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("invalid_json")?;
    if !is_allowed_side_agent(agent_id) {
        return Err("operation_restricted");
    }

    match rec.get("carry") {
        None | Some(Value::Null) => {}
        Some(Value::Object(carry)) => match carry.get("entryId") {
            Some(Value::String(s)) if !s.is_empty() => return Err("conflict"),
            None | Some(Value::Null) => {}
            _ => return Err("invalid_json"),
        },
        Some(_) => return Err("invalid_json"),
    }

    if rec
        .get("task")
        .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        return Err("invalid_json");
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

    Ok((
        BoundSession {
            session_id: session_id.to_owned(),
            own_agent_id: agent_id.to_owned(),
            effective_origin: effective_origin.to_owned(),
        },
        rec.clone(),
    ))
}

/// Ensures `session_id` does not refer to a private internal side session in `sessions.json`.
pub(crate) fn ensure_not_hidden_session(
    profile: &Path,
    session_id: &str,
) -> Result<(), &'static str> {
    if !is_valid_store_session_id(session_id) {
        return Err("invalid_session_id");
    }
    let Some(raw_sessions) = read_safe_json_rel(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw_sessions.as_object().ok_or("invalid_json")?;
    if obj.get("version").and_then(Value::as_u64) != Some(SESSIONS_VERSION) {
        return Err("unsupported_version");
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("invalid_json")?;
    if list.len() > MAX_SESSIONS {
        return Err("invalid_json");
    }
    for item in list {
        let rec = item.as_object().ok_or("invalid_json")?;
        if rec.get("id").and_then(Value::as_str) == Some(session_id) {
            check_record_not_hidden_side(rec)?;
            break;
        }
    }
    Ok(())
}

fn check_record_not_hidden_side(rec: &Map<String, Value>) -> Result<(), &'static str> {
    match rec.get("side") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Object(side)) => {
            if side
                .get("of")
                .and_then(Value::as_str)
                .is_some_and(|of| !of.is_empty())
            {
                return Err("session_not_started");
            }
            Err("invalid_json")
        }
        Some(_) => Err("invalid_json"),
    }
}

/// Builds the wire `{ action: "list", ownAgentId, agents }` reply for an already
/// verified `BoundSession`, using read-only desktop agent detection and caches.
pub fn list_agents_for_bound(
    profile: &Path,
    registered_settings: &Value,
    bound: &BoundSession,
) -> Result<Value, &'static str> {
    if !is_valid_store_session_id(&bound.session_id) {
        return Err("invalid_session_id");
    }
    if !is_allowed_side_agent(&bound.own_agent_id) {
        return Err("operation_restricted");
    }
    let settings_obj = registered_settings.as_object().ok_or("invalid_request")?;
    validate_settings_for_sideagents(profile, settings_obj)?;
    validate_provider_state(profile, settings_obj)?;

    let sanitized_settings = strip_external_default_agent(registered_settings);
    let effective_settings = sanitized_settings.as_ref().unwrap_or(registered_settings);
    let frame = agents::agents(profile, effective_settings)?;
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
        read_overview_versions(profile, effective_settings)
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

fn validate_settings_for_sideagents(
    profile: &Path,
    settings_obj: &Map<String, Value>,
) -> Result<(), &'static str> {
    if let Some(ver) = settings_obj.get("version")
        && ver.as_u64() != Some(SETTINGS_VERSION)
    {
        return Err("unsupported_version");
    }
    let has_reg_v1 = match settings_obj.get("agentRegistrationVersion") {
        None => false,
        Some(v) if v.as_u64() == Some(AGENT_REGISTRATION_VERSION) => true,
        Some(_) => return Err("unsupported_version"),
    };
    let has_agents_obj = settings_obj
        .get("agents")
        .and_then(Value::as_object)
        .is_some();
    if !has_reg_v1 && !has_agents_obj {
        let has_legacy = probe_rel_entry(profile, &["state", "sessions.json"])?
            .is_some_and(|(_, m)| m.is_file())
            || probe_rel_entry(profile, &["state", "routines.json"])?
                .is_some_and(|(_, m)| m.is_file());
        if has_legacy {
            return Err("unsupported_version");
        }
    }
    Ok(())
}

fn strip_external_default_agent(settings: &Value) -> Option<Value> {
    let general = settings.get("general")?.as_object()?;
    let has_external = ["defaultAgent", "lastUsedAgent"].iter().any(|key| {
        general
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|id| is_agent_id(id) && harness_of(id) == "external")
    });
    if !has_external {
        return None;
    }
    let mut cloned = settings.clone();
    if let Some(general_mut) = cloned.get_mut("general").and_then(Value::as_object_mut) {
        for key in ["defaultAgent", "lastUsedAgent"] {
            if general_mut
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .is_some_and(|id| is_agent_id(id) && harness_of(id) == "external")
            {
                general_mut.remove(key);
            }
        }
    }
    Some(cloned)
}

fn validate_provider_state(
    profile: &Path,
    settings_obj: &Map<String, Value>,
) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "agent-providers.json"],
        MAX_AGENTS_CACHE_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw.as_object().ok_or("invalid_json")?;
    if obj.get("version").and_then(Value::as_u64) != Some(AGENT_PROVIDERS_VERSION) {
        return Err("unsupported_version");
    }
    let agents_map = obj
        .get("agents")
        .and_then(Value::as_object)
        .ok_or("invalid_json")?;

    let mut disabled: HashSet<&str> = HashSet::new();
    if let Some(arr) = settings_obj.get("disabledAgents").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.as_str() {
                disabled.insert(id);
            }
        }
    }
    let mut uninstalled_harnesses: HashSet<&str> = HashSet::new();
    let mut registered: HashSet<&str> = HashSet::new();
    if let Some(map) = settings_obj.get("agents").and_then(Value::as_object) {
        for (id, val) in map {
            let Some(entry) = val.as_object() else {
                continue;
            };
            let uninstalled = entry
                .get("uninstalled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if uninstalled {
                uninstalled_harnesses.insert(id.as_str());
                continue;
            }
            let enabled = entry.get("enabled").and_then(Value::as_bool) == Some(true);
            let hidden = entry
                .get("hidden")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if enabled && !hidden {
                registered.insert(id.as_str());
            }
        }
    }
    if let Some(arr) = settings_obj.get("addedAgents").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_str)
                && !uninstalled_harnesses.contains(harness_of(id))
            {
                registered.insert(id);
            }
        }
    }

    let mut bound_agents: Vec<Vec<&str>> = Vec::new();
    for (id, entry_val) in agents_map {
        if !is_agent_id(id) {
            continue;
        }
        let entry = entry_val.as_object().ok_or("invalid_json")?;
        if entry
            .get("officialDisabled")
            .is_some_and(|v| !v.is_boolean())
        {
            return Err("invalid_json");
        }
        let bindings = entry
            .get("bindings")
            .and_then(Value::as_array)
            .ok_or("invalid_json")?;
        let mut provider_ids = Vec::new();
        for item in bindings {
            let b_obj = item.as_object().ok_or("invalid_json")?;
            let pid = b_obj
                .get("providerId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("invalid_json")?;
            provider_ids.push(pid);
        }
        if !provider_ids.is_empty()
            && registered.contains(id.as_str())
            && !disabled.contains(id.as_str())
        {
            bound_agents.push(provider_ids);
        }
    }

    if bound_agents.is_empty() {
        return Ok(());
    }

    let known_providers = match read_safe_json_rel(
        profile,
        &["state", "providers.json"],
        MAX_AGENTS_CACHE_BYTES,
    )? {
        None => HashSet::new(),
        Some(praw) => {
            let pobj = praw.as_object().ok_or("invalid_json")?;
            if pobj.get("version").and_then(Value::as_u64) != Some(PROVIDERS_VERSION) {
                return Err("unsupported_version");
            }
            if pobj.get("partial") == Some(&Value::Bool(true)) {
                return Err("conflict");
            }
            let list = pobj
                .get("providers")
                .and_then(Value::as_array)
                .ok_or("invalid_json")?;
            let mut ids = HashSet::with_capacity(list.len());
            for item in list {
                let rec = item.as_object().ok_or("invalid_json")?;
                let id = rec
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or("invalid_json")?;
                ids.insert(id.to_owned());
            }
            ids
        }
    };

    for pids in bound_agents {
        if !pids.iter().any(|pid| known_providers.contains(*pid)) {
            return Err("not_found");
        }
    }
    Ok(())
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

pub(crate) fn is_valid_store_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SIDE_ID_BYTES
        && !value.chars().any(char::is_control)
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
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

pub(crate) fn probe_profile_dir(profile: &Path) -> Result<Option<fs::Metadata>, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("invalid_path");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) if err.kind() == ErrorKind::PermissionDenied => Err("operation_restricted"),
        Err(_) => Err("request_failed"),
    }
}

pub(crate) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err("invalid_path");
    }
    let Some(profile_meta) = probe_profile_dir(profile)? else {
        return Ok(None);
    };
    if !profile_meta.is_dir() {
        return Err("invalid_path");
    }
    let mut current = profile.to_path_buf();
    let mut last_meta = None;
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains(['/', '\\', '\0']) {
            return Err("invalid_path");
        }
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if idx + 1 < segments.len() && !meta.is_dir() {
                    return Err("invalid_path");
                }
                last_meta = Some(meta);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                return Err("operation_restricted");
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(last_meta.map(|meta| (current, meta)))
}

pub(crate) fn read_safe_json_rel(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("invalid_path");
    }
    if meta.len() > max_bytes as u64 {
        return Err("invalid_json");
    }
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            return Err("operation_restricted");
        }
        Err(_) => return Err("request_failed"),
    };
    let handle_meta = file.metadata().map_err(|_| "request_failed")?;
    if !handle_meta.is_file() {
        return Err("invalid_path");
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("invalid_json");
    }
    serde_json::from_slice::<Value>(&buf)
        .map(Some)
        .map_err(|_| "invalid_json")
}

fn check_running_sessions_for(profile: &Path, session_id: &str) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw.as_object().ok_or("invalid_json")?;
    if obj.get("version").and_then(Value::as_u64) != Some(RUNNING_SESSIONS_VERSION) {
        return Err("unsupported_version");
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("invalid_json")?;
    if sessions.len() > MAX_SESSIONS {
        return Err("invalid_json");
    }
    let mut target_running = false;
    for entry in sessions {
        let running_id = match entry {
            Value::String(id) if !id.is_empty() => id.as_str(),
            Value::Object(map) => map
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("invalid_json")?,
            _ => return Err("invalid_json"),
        };
        if running_id == session_id {
            target_running = true;
        }
    }
    if target_running {
        return Err("session_busy");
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
            Err("conflict")
        );

        let user = resolve_bound_session(profile, Some("sess-user")).expect("user session");
        assert_eq!(user.own_agent_id, "codex");
        assert!(user.is_user_session());

        let task = resolve_bound_session(profile, Some("sess-task")).expect("task session");
        assert!(!task.is_user_session());

        // An unrelated running session does not block an idle bound session.
        write_json(
            &profile.join("state/running-sessions.json"),
            &json!({
                "version": 1,
                "sessions": [{ "sessionId": "sess-other", "waitingForUser": false }]
            }),
        );
        assert!(resolve_bound_session(profile, Some("sess-user")).is_ok());

        // Target session recorded as running fails with session_busy (string or object form).
        write_json(
            &profile.join("state/running-sessions.json"),
            &json!({"version": 1, "sessions": ["sess-user"]}),
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-user")),
            Err("session_busy")
        );
        write_json(
            &profile.join("state/running-sessions.json"),
            &json!({
                "version": 1,
                "sessions": [{ "sessionId": "sess-user", "waitingForUser": true }]
            }),
        );
        assert_eq!(
            resolve_bound_session(profile, Some("sess-user")),
            Err("session_busy")
        );
    }

    #[test]
    fn distinguishes_invalid_arguments_local_data_paths_and_hidden_session_privacy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let profile = dir.path().join("profile");

        // Invalid session ids fail with invalid_session_id before touching disk.
        for bad_id in ["../escape", "a/b", "a\\b", ".", "..", "bad\x07id"] {
            assert_eq!(
                resolve_bound_session(&profile, Some(bad_id)),
                Err("invalid_session_id")
            );
        }
        assert_eq!(
            resolve_bound_session(Path::new(""), Some("sess-1")),
            Err("invalid_path")
        );

        // Non-directory profile or state path fails with invalid_path.
        let file_profile = dir.path().join("not-a-dir");
        fs::write(&file_profile, b"x").expect("write file");
        assert_eq!(
            resolve_bound_session(&file_profile, Some("sess-1")),
            Err("invalid_path")
        );
        fs::create_dir_all(&profile).expect("profile dir");
        fs::write(profile.join("state"), b"not-dir").expect("write state file");
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-1")),
            Err("invalid_path")
        );
        fs::remove_file(profile.join("state")).expect("remove state file");

        // Hidden side session stays private even when archived or marked with a parent.
        let mut hidden_archived = session_record("sess-hidden", "codex", "user");
        hidden_archived["side"] = json!({"of": "sess-user"});
        hidden_archived["archivedAt"] = json!(1_700_000_009_000i64);
        hidden_archived["parentId"] = json!("sess-user");

        let mut bad_side = session_record("sess-bad-side", "codex", "user");
        bad_side["side"] = json!({});

        let mut bad_carry = session_record("sess-bad-carry", "codex", "user");
        bad_carry["carry"] = json!(42);

        write_json(
            &profile.join("state/sessions.json"),
            &json!({
                "version": 1,
                "sessions": [
                    session_record("sess-user", "codex", "user"),
                    hidden_archived,
                    bad_side,
                    bad_carry,
                ]
            }),
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-hidden")),
            Err("session_not_started")
        );
        assert_eq!(
            ensure_not_hidden_session(&profile, "sess-hidden"),
            Err("session_not_started")
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-bad-side")),
            Err("invalid_json")
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-bad-carry")),
            Err("invalid_json")
        );

        // Quarantined sessions-unreadable.json fails closed with invalid_json.
        write_json(&profile.join("state/sessions-unreadable.json"), &json!({}));
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-user")),
            Err("invalid_json")
        );
        fs::remove_file(profile.join("state/sessions-unreadable.json")).expect("remove");

        // Unsupported running-sessions.json version vs malformed entry.
        write_json(
            &profile.join("state/running-sessions.json"),
            &json!({"version": 99, "sessions": []}),
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-user")),
            Err("unsupported_version")
        );
        write_json(
            &profile.join("state/running-sessions.json"),
            &json!({"version": 1, "sessions": [123]}),
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-user")),
            Err("invalid_json")
        );
        fs::remove_file(profile.join("state/running-sessions.json")).expect("remove");

        // Duplicate ids return conflict; unsupported sessions.json version returns unsupported_version.
        write_json(
            &profile.join("state/sessions.json"),
            &json!({
                "version": 1,
                "sessions": [
                    session_record("sess-user", "codex", "user"),
                    session_record("sess-user", "codex", "user"),
                ]
            }),
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-user")),
            Err("conflict")
        );
        write_json(
            &profile.join("state/sessions.json"),
            &json!({"version": 2, "sessions": []}),
        );
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-user")),
            Err("unsupported_version")
        );
        fs::write(profile.join("state/sessions.json"), b"{bad json").expect("corrupt");
        assert_eq!(
            resolve_bound_session(&profile, Some("sess-user")),
            Err("invalid_json")
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_profile_state_and_session_files() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        write_json(
            &real.join("state/sessions.json"),
            &json!({"version": 1, "sessions": [session_record("sess-1", "codex", "user")]}),
        );
        let linked_profile = dir.path().join("linked-profile");
        symlink(&real, &linked_profile).expect("symlink profile");
        assert_eq!(
            resolve_bound_session(&linked_profile, Some("sess-1")),
            Err("operation_restricted")
        );

        let prof2 = dir.path().join("prof2");
        fs::create_dir_all(prof2.join("state")).expect("state dir");
        symlink(
            real.join("state/sessions.json"),
            prof2.join("state/sessions.json"),
        )
        .expect("symlink sessions.json");
        assert_eq!(
            resolve_bound_session(&prof2, Some("sess-1")),
            Err("operation_restricted")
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

        // External defaultAgent does not block native side-agent listing.
        let mut settings_with_ext_default = settings.clone();
        settings_with_ext_default["general"] = json!({
            "defaultAgent": "external~custom-0123456789ab"
        });
        let with_ext_default = list_agents(&profile, &settings_with_ext_default, Some("sess-1"))
            .expect("external default should not block listing");
        assert_eq!(with_ext_default["ownAgentId"], "codex");

        // Invalid or unsupported settings fail with distinct errors.
        assert_eq!(
            list_agents(&profile, &json!(null), Some("sess-1")),
            Err("invalid_request")
        );
        assert_eq!(
            list_agents(&profile, &json!({"version": 2}), Some("sess-1")),
            Err("unsupported_version")
        );

        // Official disabled with dangling custom binding must fail closed with not_found, never empty list.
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
            Err("not_found")
        );

        // Partial providers store returns conflict; invalid version returns unsupported_version.
        write_json(
            &profile.join("state/providers.json"),
            &json!({ "version": 1, "partial": true, "providers": [] }),
        );
        assert_eq!(
            list_agents(&profile, &settings, Some("sess-1")),
            Err("conflict")
        );
        write_json(
            &profile.join("state/providers.json"),
            &json!({ "version": 2, "providers": [] }),
        );
        assert_eq!(
            list_agents(&profile, &settings, Some("sess-1")),
            Err("unsupported_version")
        );

        // Corrupt agent-providers.json returns invalid_json.
        fs::write(profile.join("state/agent-providers.json"), b"{bad").expect("corrupt");
        assert_eq!(
            list_agents(&profile, &settings, Some("sess-1")),
            Err("invalid_json")
        );
    }
}
