//! Local desktop `settings` service dispatcher.
//!
//! Handles desktop settings read/write actions directly in Rust against the
//! profile's `settings.json` (and `browser-visits.json`), returning safe static
//! domain error codes on validation, permission, or persistence errors.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::developer::{handle_pick_developer_path, handle_set_scratch_root};
use super::diagnostics::handle_diagnostics;
use super::git_tools::handle_git_tools;
use super::patch::handle_patch;
use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::proxy::{handle_proxy_read, handle_proxy_write};
use super::site_visits::handle_site_visits;
use super::sites::{handle_brought_sites, handle_browser_sites};
use super::system_name::handle_system_name;
use super::themes::{handle_theme_action, is_theme_action};
use super::workspaces::{handle_workspace_action, is_workspace_action};
use super::{
    MAX_LAST_SESSION_CHARS, is_regular_single_link_file, is_symlink_or_reparse, json_i64_opt,
    parse_saved_board_view, parse_saved_split, parse_saved_terminal_dock, utf16_len,
    validate_host_filter,
};

const MAX_STATE_JSON_BYTES: u64 = 32 * 1024 * 1024;

/// Executes a local `settings` service request.
///
/// Returns `Ok((response, next_state))`:
/// - `response`: wire `data` payload for the `settings` service reply.
/// - `next_state`: `None` for read-only calls or writes that do not alter
///   `settings.json` (`siteVisits`), or `Some((next_raw, next_snapshot))` when
///   `settings.json` was updated.
///
/// Returns a `SafeErrorCode` (`"invalid_request"`, `"unexpected_field"`,
/// `"unsupported_op"`, `"operation_restricted"`, `"not_found"`, `"conflict"`,
/// `"project_unavailable"`, `"request_failed"`) on validation, policy, or
/// persistence errors.
pub fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
    system_zh: bool,
    launch_zh: Option<bool>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    if super::agent_sources::handles(action) {
        return super::agent_sources::service(profile, raw, snapshot, data);
    }
    if super::agent_prefs::handles(action) {
        return super::agent_prefs::service(profile, raw, snapshot, data);
    }
    if super::agent_profile::handles(action) {
        return super::agent_profile::service(profile, raw, snapshot, data);
    }
    if super::agent_paths::handles(action) {
        return super::agent_paths::service(profile, raw, snapshot, data);
    }
    if super::agent_update::handles(action) {
        return super::agent_update::service(profile, raw, snapshot, data);
    }

    if is_workspace_action(action) {
        return handle_workspace_action(profile, raw, snapshot, action, obj);
    }

    if is_theme_action(action) {
        return handle_theme_action(profile, raw, snapshot, action, obj, system_zh, launch_zh);
    }

    match action {
        "get" => {
            if obj.len() != 1 {
                return Err("invalid_request");
            }
            Ok((snapshot.clone(), None))
        }
        "patch" => handle_patch(profile, raw, snapshot, obj),
        "hostFilter" => handle_host_filter(profile, raw, snapshot, obj),
        "remember" => handle_remember(profile, raw, snapshot, obj),
        "rememberProject" => handle_remember_project(profile, raw, snapshot, obj),
        "rememberSplit" => handle_remember_split(profile, raw, snapshot, obj),
        "rememberBoardView" => handle_remember_board_view(profile, raw, snapshot, obj),
        "rememberTerminalDock" => handle_remember_terminal_dock(profile, raw, snapshot, obj),
        "siteVisits" => handle_site_visits(profile, obj),
        "systemName" => handle_system_name(obj),
        "gitTools" => handle_git_tools(raw, obj),
        "diagnostics" => handle_diagnostics(profile, obj),
        "browserSites" | "removeBrowserSite" => handle_browser_sites(profile, action, obj),
        "broughtSites" | "removeBroughtSite" => handle_brought_sites(profile, action, obj),
        "developerPaths" => handle_developer_paths(raw, obj),
        "pickDeveloperPath" => handle_pick_developer_path(profile, raw, snapshot, obj),
        "desktopFolders" => handle_desktop_folders(profile, raw, snapshot, obj),
        "setScratchRoot" => handle_set_scratch_root(profile, raw, snapshot, obj),
        "networkProxy" => handle_proxy_read(raw, obj, false),
        "browserProxy" => handle_proxy_read(raw, obj, true),
        "setNetworkProxy" => handle_proxy_write(profile, raw, snapshot, obj, false),
        "setBrowserProxy" => handle_proxy_write(profile, raw, snapshot, obj, true),
        _ => Err("unsupported_op"),
    }
}

fn handle_host_filter(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 {
        return Err("unexpected_field");
    }
    let filter = match data.get("filter") {
        Some(Value::Null) => None,
        Some(val) => Some(validate_host_filter(val).map_err(|_| "invalid_request")?),
        None => return Err("invalid_request"),
    };

    let current = snapshot
        .get("hostFilter")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if current == filter {
        let reply = json!({
            "action": "hostFilter",
            "filter": filter.map_or(Value::Null, Value::String),
        });
        return Ok((reply, None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    match &filter {
        Some(val) => {
            next_raw.insert("hostFilter".into(), Value::String(val.clone()));
            next_snap.insert("hostFilter".into(), Value::String(val.clone()));
        }
        None => {
            next_raw.remove("hostFilter");
            next_snap.remove("hostFilter");
        }
    }

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    let reply = json!({
        "action": "hostFilter",
        "filter": filter.map_or(Value::Null, Value::String),
    });
    Ok((reply, Some((next_raw_val, Value::Object(next_snap)))))
}

fn handle_remember_board_view(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.contains_key("boardView") {
        return Err("invalid_request");
    }
    let clean = parse_saved_board_view(data.get("boardView").ok_or("invalid_request")?)
        .ok_or("invalid_request")?;

    let current_rev = snapshot
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if snapshot.get("boardView") == Some(&clean) {
        return Ok((
            json!({
                "remembered": true,
                "boardView": clean,
                "revision": current_rev,
            }),
            None,
        ));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_rev = current_rev.saturating_add(1);
    next_raw.insert("boardView".into(), clean.clone());
    next_snap.insert("boardView".into(), clean.clone());
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    Ok((
        json!({
            "remembered": true,
            "boardView": clean,
            "revision": next_rev,
        }),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

fn handle_remember_terminal_dock(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.contains_key("terminalDock") {
        return Err("invalid_request");
    }
    let clean = parse_saved_terminal_dock(data.get("terminalDock").ok_or("invalid_request")?)
        .ok_or("invalid_request")?;

    let current_rev = snapshot
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if snapshot.get("terminalDock") == Some(&clean) {
        return Ok((
            json!({
                "remembered": true,
                "terminalDock": clean,
                "revision": current_rev,
            }),
            None,
        ));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_rev = current_rev.saturating_add(1);
    next_raw.insert("terminalDock".into(), clean.clone());
    next_snap.insert("terminalDock".into(), clean.clone());
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    Ok((
        json!({
            "remembered": true,
            "terminalDock": clean,
            "revision": next_rev,
        }),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

fn handle_remember(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.contains_key("session") {
        return Err("invalid_request");
    }
    let target = match data.get("session") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() && utf16_len(s) <= MAX_LAST_SESSION_CHARS => {
            let listed = load_listed_session_ids(profile)?;
            if !listed.contains(s.as_str()) {
                return Err("invalid_request");
            }
            Some(s.clone())
        }
        _ => return Err("invalid_request"),
    };

    let restore = snapshot
        .pointer("/general/restoreLastSession")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !restore {
        return Err("operation_restricted");
    }

    let next_val = target.map_or(Value::Null, Value::String);
    if snapshot.get("lastSession") == Some(&next_val) {
        return Ok((json!({ "remembered": true }), None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_rev = snapshot
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_raw.insert("lastSession".into(), next_val.clone());
    next_snap.insert("lastSession".into(), next_val);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;
    Ok((
        json!({ "remembered": true }),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

fn handle_remember_project(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.contains_key("project") {
        return Err("invalid_request");
    }
    let resolved = match data.get("project") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(resolve_registered_project(profile, s)?),
        _ => return Err("invalid_request"),
    };

    let next_val = resolved.map_or(Value::Null, Value::String);
    if snapshot.get("lastProject") == Some(&next_val) {
        return Ok((json!({ "remembered": true }), None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_rev = snapshot
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_raw.insert("lastProject".into(), next_val.clone());
    next_snap.insert("lastProject".into(), next_val);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;
    Ok((
        json!({ "remembered": true }),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

fn handle_remember_split(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.contains_key("split") {
        return Err("invalid_request");
    }
    let next_val = match data.get("split") {
        Some(Value::Null) => Value::Null,
        Some(raw_split) => {
            let clean = parse_saved_split(raw_split).ok_or("invalid_request")?;
            let mut sessions = Vec::new();
            collect_split_sessions(clean.get("root"), &mut sessions);
            let listed = load_listed_session_ids(profile)?;
            if sessions.iter().any(|id| !listed.contains(id.as_str())) {
                return Err("invalid_request");
            }
            clean
        }
        None => return Err("invalid_request"),
    };

    let restore = snapshot
        .pointer("/general/restoreLastSession")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !restore {
        return Err("operation_restricted");
    }

    if snapshot.get("lastSplit") == Some(&next_val) {
        return Ok((json!({ "remembered": true }), None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_rev = snapshot
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_raw.insert("lastSplit".into(), next_val.clone());
    next_snap.insert("lastSplit".into(), next_val);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;
    Ok((
        json!({ "remembered": true }),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

fn collect_split_sessions(node: Option<&Value>, out: &mut Vec<String>) {
    let Some(obj) = node.and_then(Value::as_object) else {
        return;
    };
    match obj.get("kind").and_then(Value::as_str) {
        Some("pane") => {
            if let Some(session) = obj.get("session").and_then(Value::as_str) {
                out.push(session.to_owned());
            }
        }
        Some("split") => {
            if let Some(children) = obj.get("children").and_then(Value::as_array) {
                for child in children {
                    collect_split_sessions(Some(child), out);
                }
            }
        }
        _ => {}
    }
}

fn handle_developer_paths(
    raw: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let dev = raw.get("developerPaths").and_then(Value::as_object);
    let shell_path = dev
        .and_then(|d| d.get("shellPath"))
        .cloned()
        .unwrap_or(Value::Null);
    let worktree_root = dev
        .and_then(|d| d.get("worktreeRoot"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok((
        json!({
            "shellPath": shell_path,
            "worktreeRoot": worktree_root,
        }),
        None,
    ))
}

fn handle_desktop_folders(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let profile_str = profile.to_str().ok_or(REQUEST_FAILED)?;
    let scratch_root = raw
        .pointer("/desktopPreferences/scratchRoot")
        .cloned()
        .unwrap_or(Value::Null);
    let scratch_session_subdirs = snapshot
        .pointer("/general/scratchSessionSubdirs")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok((
        json!({
            "profile": profile_str,
            "scratchRoot": scratch_root,
            "scratchSessionSubdirs": scratch_session_subdirs,
        }),
        None,
    ))
}

// ---------------------------------------------------------------------------
// Bounded read-only profile state readers for `remember*` actions
// ---------------------------------------------------------------------------

pub(super) fn read_state_json(
    profile: &Path,
    file_name: &str,
) -> Result<Option<Value>, &'static str> {
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    }
    let path = state_dir.join(file_name);
    let lmeta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err("operation_restricted");
    }
    if lmeta.len() > MAX_STATE_JSON_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err("operation_restricted");
    }
    if fmeta.len() > MAX_STATE_JSON_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_STATE_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_STATE_JSON_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(trimmed)
        .map(Some)
        .map_err(|_| REQUEST_FAILED)
}

fn load_listed_session_ids(profile: &Path) -> Result<HashSet<String>, &'static str> {
    let Some(doc) = read_state_json(profile, "sessions.json")? else {
        return Ok(HashSet::new());
    };
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    if json_i64_opt(obj.get("version")) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let arr = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;

    let mut by_id: HashMap<&str, &Map<String, Value>> = HashMap::with_capacity(arr.len());
    for item in arr {
        let rec = item.as_object().ok_or(REQUEST_FAILED)?;
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        by_id.insert(id, rec);
    }

    let mut listed = HashSet::with_capacity(by_id.len());
    for (&id, rec) in &by_id {
        let origin = rec.get("origin").and_then(Value::as_str).unwrap_or("");
        if !matches!(origin, "user" | "subagent" | "bot_main" | "bot_work") {
            continue;
        }
        if is_side_record(id, &by_id) || is_archived_record(id, &by_id) {
            continue;
        }
        listed.insert(id.to_owned());
    }
    Ok(listed)
}

fn is_side_record(start_id: &str, by_id: &HashMap<&str, &Map<String, Value>>) -> bool {
    let mut cur_id = start_id;
    let mut seen = HashSet::new();
    while let Some(rec) = by_id.get(cur_id) {
        if !seen.insert(cur_id) {
            break;
        }
        if rec
            .get("side")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
        {
            return true;
        }
        if rec.get("origin").and_then(Value::as_str) != Some("subagent") {
            return false;
        }
        let Some(parent) = rec
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
        else {
            break;
        };
        cur_id = parent;
    }
    false
}

fn is_archived_record(start_id: &str, by_id: &HashMap<&str, &Map<String, Value>>) -> bool {
    let mut cur_id = start_id;
    let mut depth = 0usize;
    while let Some(rec) = by_id.get(cur_id) {
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            return true;
        }
        let Some(parent) = rec
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty() && *p != cur_id)
        else {
            break;
        };
        depth += 1;
        if depth > 64 {
            break;
        }
        cur_id = parent;
    }
    false
}

fn resolve_registered_project(profile: &Path, requested: &str) -> Result<String, &'static str> {
    if requested.is_empty() || requested.contains('\0') {
        return Err("project_unavailable");
    }
    let Some(doc) = read_state_json(profile, "projects.json")? else {
        return Err("project_unavailable");
    };
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    if json_i64_opt(obj.get("version")) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    for item in arr {
        let rec = item.as_object().ok_or(REQUEST_FAILED)?;
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(path) = rec.get("path").and_then(Value::as_str) else {
            return Err(REQUEST_FAILED);
        };
        if path == requested {
            if fs::metadata(path).is_ok_and(|meta| meta.is_dir()) {
                return Ok(path.to_owned());
            }
            return Err("project_unavailable");
        }
    }
    Err("project_unavailable")
}
