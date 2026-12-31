//! Native cold-state `agentFolder` and `readAgentFile` handlers mirroring
//! `src/agent-host/agent-files.ts`, `src/agent-host/acp/agy-store.ts`, and
//! `native/desktop/preview/live-files.ts`.
//!
//! Only operates when the caller supplies an explicit `SessionScope::Bound(session)`
//! and the profile is in a verified cold state (`running-sessions.json` absent or empty,
//! `sessions-unreadable.json` absent, and `sessions.json` valid v1). Never simulates an
//! agent or grants implicit cross-session access.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::outside::{
    canonical_display, has_ascii_drive_prefix, is_strictly_inside_abs, os_home_dir,
    safe_outside_path,
};
use super::roots;
use super::{
    REDACTED, ReadOutcome, check_optional_fields, file_read_limit, has_binary_nul, has_utf16_bom,
    is_gone_error, open_verified_regular_file, read_bounded, redact_log_text,
};

const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS: usize = 20_000;

const DEFAULT_AGY_APP_DATA_DIR: &str = "antigravity-cli";
const AGY_APP_DATA_DIRS: &[&str] = &[
    "antigravity-cli",
    "antigravity",
    "antigravity-ide",
    "antigravity-idea",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionScope<'a> {
    /// Caller did not supply session binding (`files()` / legacy `handle_scoped()`).
    Unknown,
    /// Caller explicitly supplied the row's authorized session binding (`None` = unbound).
    Bound(Option<&'a str>),
}

struct SessionLookup {
    agent_id: String,
    acp_session_id: String,
    config_dir: Option<String>,
    project_path: String,
    workspace_path: String,
    archived: bool,
}

fn is_safe_agy_session_segment(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || value == "." || value == ".." {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_safe_agy_app_data_dir(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || value == "." || value == ".." {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn harness_of(agent_id: &str) -> &str {
    agent_id.split_once('~').map_or(agent_id, |(h, _)| h)
}

fn is_valid_agent_id_shape(agent_id: &str) -> bool {
    if agent_id.is_empty() || agent_id.len() > 128 || agent_id.chars().any(char::is_control) {
        return false;
    }
    let harness = harness_of(agent_id);
    !harness.is_empty()
        && harness
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_absolute_for_host(value: &str) -> bool {
    if cfg!(windows) {
        has_ascii_drive_prefix(value) || value.starts_with(r"\\") || value.starts_with("//")
    } else {
        value.starts_with('/')
    }
}

fn verify_cold_session_stores(profile: &Path) -> Result<(), &'static str> {
    if roots::state_entry_exists(profile, "sessions-unreadable.json")? {
        return Err("needs_host");
    }
    if let Some(running) =
        roots::read_safe_state_json_bounded(profile, "running-sessions.json", MAX_AUX_JSON_BYTES)?
    {
        let obj = running.as_object().ok_or("needs_host")?;
        if obj.get("version").and_then(Value::as_u64) != Some(1) {
            return Err("needs_host");
        }
        let sessions = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or("needs_host")?;
        if !sessions.is_empty() {
            // Active or interrupted sessions require Node reconciliation.
            return Err("needs_host");
        }
    }
    Ok(())
}

fn lookup_persisted_session(
    profile: &Path,
    session_id: &str,
) -> Result<Option<SessionLookup>, &'static str> {
    verify_cold_session_stores(profile)?;
    let Some(raw) =
        roots::read_safe_state_json_bounded(profile, "sessions.json", MAX_SESSIONS_JSON_BYTES)?
    else {
        // Broker passed a bound session id, so missing sessions.json cannot be verified locally.
        return Err("needs_host");
    };
    let obj = raw.as_object().ok_or("needs_host")?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("needs_host");
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if list.len() > MAX_SESSIONS {
        return Err("needs_host");
    }

    let mut found: Option<SessionLookup> = None;
    for item in list {
        let rec = item.as_object().ok_or("needs_host")?;
        let id = rec.get("id").and_then(Value::as_str).ok_or("needs_host")?;
        if id != session_id {
            continue;
        }
        if found.is_some() {
            return Err("needs_host");
        }
        let agent_id = rec
            .get("agentId")
            .and_then(Value::as_str)
            .filter(|s| is_valid_agent_id_shape(s))
            .ok_or("needs_host")?;
        let acp_session_id = rec
            .get("acpSessionId")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        let project_path = rec
            .get("projectPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("needs_host")?;
        let config_dir = match rec.get("configDir") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.is_empty() && !s.contains('\0') => Some(s.clone()),
            _ => return Err("needs_host"),
        };
        let archived = match rec.get("archivedAt") {
            None | Some(Value::Null) => false,
            Some(v) if v.is_number() => true,
            _ => return Err("needs_host"),
        };
        let workspace_path = match rec.get("worktree") {
            None | Some(Value::Null) => project_path.to_owned(),
            Some(Value::Object(wt)) => {
                if wt.get("state").and_then(Value::as_str) != Some("ready") {
                    return Err("operation_restricted");
                }
                let wt_path = wt
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or("operation_restricted")?;
                match wt.get("cwd") {
                    None | Some(Value::Null) => wt_path.to_owned(),
                    Some(Value::String(cwd)) if !cwd.is_empty() => cwd.clone(),
                    _ => return Err("operation_restricted"),
                }
            }
            _ => return Err("needs_host"),
        };
        found = Some(SessionLookup {
            agent_id: agent_id.to_owned(),
            acp_session_id: acp_session_id.to_owned(),
            config_dir,
            project_path: project_path.to_owned(),
            workspace_path,
            archived,
        });
    }
    Ok(found)
}

fn has_agy_trajectory_sync(session_id: &str, app_data_dir: &str, home: &Path) -> bool {
    if !is_safe_agy_session_segment(session_id) || !is_safe_agy_app_data_dir(app_data_dir) {
        return false;
    }
    let dir = home
        .join(".gemini")
        .join(app_data_dir)
        .join("conversations");
    for ext in ["db", "pb"] {
        let candidate = dir.join(format!("{session_id}.{ext}"));
        if fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
            return true;
        }
    }
    false
}

fn resolve_agy_app_data_dir_sync(session_id: &str, home: &Path) -> &'static str {
    for &candidate in AGY_APP_DATA_DIRS {
        if has_agy_trajectory_sync(session_id, candidate, home) {
            return candidate;
        }
    }
    DEFAULT_AGY_APP_DATA_DIR
}

fn compute_agent_folder(
    record: &SessionLookup,
    home_override: Option<&str>,
) -> Result<Option<String>, &'static str> {
    if harness_of(&record.agent_id) != "antigravity" {
        return Ok(None);
    }
    if !is_safe_agy_session_segment(&record.acp_session_id) {
        return Ok(None);
    }
    let base_home = match record.config_dir.as_deref() {
        Some(dir) => PathBuf::from(dir),
        None => match home_override {
            Some(h) if !h.is_empty() => PathBuf::from(h),
            _ => PathBuf::from(os_home_dir().ok_or("needs_host")?),
        },
    };
    let app_data_dir = resolve_agy_app_data_dir_sync(&record.acp_session_id, &base_home);
    let joined = base_home
        .join(".gemini")
        .join(app_data_dir)
        .join("brain")
        .join(&record.acp_session_id);
    let Some(folder) = joined.to_str() else {
        return Err("request_failed");
    };
    if !safe_outside_path(folder) {
        return Err("request_failed");
    }
    Ok(Some(folder.to_owned()))
}

fn authorize_session_for_workspace(
    record: &SessionLookup,
    base: &Path,
    workspace_root: &Path,
) -> Result<(), &'static str> {
    if record.archived {
        return Err("session_closed");
    }
    let base_str = base.to_str().ok_or("operation_restricted")?;
    let ws_str = workspace_root.to_str().ok_or("operation_restricted")?;
    if !roots::same_workspace_root(&record.project_path, base_str)
        || !roots::same_workspace_root(&record.workspace_path, ws_str)
    {
        return Err("operation_restricted");
    }
    Ok(())
}

pub(super) fn handle_agent_folder(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    session_scope: SessionScope<'_>,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    handle_agent_folder_with_home(profile, base, workspace_root, session_scope, body, None)
}

pub(super) fn handle_agent_folder_with_home(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    session_scope: SessionScope<'_>,
    body: &Map<String, Value>,
    home_override: Option<&str>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &[], &[])?;
    let SessionScope::Bound(session) = session_scope else {
        return Err("needs_host");
    };
    let Some(profile) = profile else {
        return Err("needs_host");
    };
    let Some(session_id) = session.filter(|s| !s.is_empty()) else {
        return Ok(json!({ "folder": Value::Null }));
    };
    let Some(record) = lookup_persisted_session(profile, session_id)? else {
        return Ok(json!({ "folder": Value::Null }));
    };
    authorize_session_for_workspace(&record, base, workspace_root)?;
    let folder = compute_agent_folder(&record, home_override)?;
    Ok(json!({ "folder": folder }))
}

fn read_allowed_agent_file(real: &Path, shown: &str) -> Result<ReadOutcome, &'static str> {
    let (mut file, meta) = match open_verified_regular_file(real) {
        Ok(pair) => pair,
        Err("is_directory") => return Ok(ReadOutcome::Directory),
        Err(code) => return Err(code),
    };
    let limit = file_read_limit(shown);
    let reported_size = meta.len();
    if reported_size > limit {
        return Ok(ReadOutcome::TooLarge {
            size: reported_size,
            limit,
        });
    }
    let (bytes, exceeded) = read_bounded(&mut file, limit)?;
    if exceeded {
        let size = file
            .metadata()
            .map(|m| m.len())
            .unwrap_or(bytes.len() as u64)
            .max(bytes.len() as u64);
        return Ok(ReadOutcome::TooLarge { size, limit });
    }
    if has_utf16_bom(&bytes) {
        return Err("needs_host");
    }
    let size = bytes.len() as u64;
    if has_binary_nul(&bytes) {
        return Ok(ReadOutcome::Binary {
            size,
            version: String::new(),
        });
    }
    let raw_text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => return Err("needs_host"),
    };
    let safe_text = redact_log_text(&raw_text);
    let redacted = safe_text != raw_text || safe_text.contains(REDACTED);
    // Agent files are strictly read-only (`version: null`).
    Ok(ReadOutcome::Text {
        size,
        encoding: "utf-8",
        text: safe_text,
        redacted,
        version: None,
    })
}

pub(super) fn handle_read_agent_file(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    session_scope: SessionScope<'_>,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    handle_read_agent_file_with_home(profile, base, workspace_root, session_scope, body, None)
}

pub(super) fn handle_read_agent_file_with_home(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    session_scope: SessionScope<'_>,
    body: &Map<String, Value>,
    home_override: Option<&str>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &[])?;
    let raw_path = body
        .get("path")
        .and_then(Value::as_str)
        .ok_or("invalid_path")?;
    if !safe_outside_path(raw_path) {
        return Err("invalid_path");
    }
    let SessionScope::Bound(session) = session_scope else {
        return Err("needs_host");
    };
    let Some(profile) = profile else {
        return Err("needs_host");
    };
    let Some(session_id) = session.filter(|s| !s.is_empty()) else {
        return Err("operation_restricted");
    };
    if raw_path.contains('\0') || !is_absolute_for_host(raw_path) {
        return Err("invalid_request");
    }

    let Some(record) = lookup_persisted_session(profile, session_id)? else {
        return Err("not_found");
    };
    authorize_session_for_workspace(&record, base, workspace_root)?;
    let Some(folder) = compute_agent_folder(&record, home_override)? else {
        return Err("operation_restricted");
    };

    let canonical_base = fs::canonicalize(Path::new(&folder)).ok();
    let canonical_base_str = canonical_base.as_deref().map(canonical_display);

    // Reject paths outside the session's folder before touching `raw_path` on disk.
    let lex_inside = is_strictly_inside_abs(raw_path, &folder, cfg!(windows))
        || canonical_base_str
            .as_deref()
            .is_some_and(|b| is_strictly_inside_abs(raw_path, b, cfg!(windows)));
    if !lex_inside {
        return Err("operation_restricted");
    }

    let Some(base_str) = canonical_base_str else {
        return Err("not_found");
    };
    let real = fs::canonicalize(Path::new(raw_path)).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    let real_str = canonical_display(&real);
    if !is_strictly_inside_abs(&real_str, &base_str, cfg!(windows)) {
        return Err("operation_restricted");
    }

    match read_allowed_agent_file(&real, raw_path)? {
        ReadOutcome::Directory => Err("invalid_request"),
        ReadOutcome::TooLarge { size, limit } => Ok(json!({
            "kind": "too-large",
            "size": size,
            "limit": limit,
        })),
        ReadOutcome::Binary { size, .. } => Ok(json!({
            "kind": "binary",
            "size": size,
        })),
        ReadOutcome::Text {
            size,
            text,
            redacted,
            ..
        } => Ok(json!({
            "kind": "text",
            "size": size,
            "text": text,
            "redacted": redacted,
            "version": Value::Null,
        })),
    }
}
