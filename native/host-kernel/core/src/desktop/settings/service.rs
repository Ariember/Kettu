//! Local desktop `settings` service dispatcher.
//!
//! Handles common read/write settings actions directly in Rust against the
//! profile's `settings.json` (and `browser-visits.json`), returning
//! `Err("needs_host")` before any mutation when credentials or live host side
//! effects require the Node service, and returning safe static error codes on
//! validation or I/O errors so failed writes are never double-executed.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::diagnostics::handle_diagnostics;
use super::git_tools::handle_git_tools;
use super::patch::handle_patch;
use super::persist::{prepare_raw_for_write, write_settings_json};
use super::site_visits::handle_site_visits;
use super::system_name::handle_system_name;
use super::themes::handle_theme_state;
use super::workspaces::{handle_workspace_action, is_workspace_action};
use super::{
    MAX_LAST_SESSION_CHARS, NEEDS_HOST, has_control_char, is_regular_single_link_file,
    is_symlink_or_reparse, json_i64_opt, parse_saved_board_view, parse_saved_split,
    parse_saved_terminal_dock, utf16_len, validate_host_filter,
};

const MAX_STATE_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PROXY_URL_CHARS: usize = 4096;

/// Executes a local `settings` service request.
///
/// Returns `Ok((response, next_state))`:
/// - `response`: wire `data` payload for the `settings` service reply.
/// - `next_state`: `None` for read-only calls or writes that do not alter
///   `settings.json` (`siteVisits`), or `Some((next_raw, next_snapshot))` when
///   `settings.json` was updated.
///
/// Returns `Err("needs_host")` only before any disk write when Node host
/// ownership, credentials, or live side effects are required. Returns a
/// `SafeErrorCode` (`"invalid_request"`, `"unexpected_field"`,
/// `"operation_restricted"`, `"not_found"`, `"conflict"`,
/// `"project_unavailable"`, `"request_failed"`) on validation or persistence
/// errors so the caller never replays failed actions.
pub fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
    system_zh: bool,
    launch_zh: Option<bool>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let _ = (system_zh, launch_zh);

    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    if is_workspace_action(action) {
        return handle_workspace_action(profile, raw, snapshot, action, obj);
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
        "themeState" => handle_theme_state(profile, snapshot, obj),
        "systemName" => handle_system_name(obj),
        "gitTools" => handle_git_tools(raw, obj),
        "diagnostics" => handle_diagnostics(profile, obj),
        "browserSites" => handle_empty_browser_sites(profile, obj),
        "broughtSites" => handle_empty_brought_sites(profile, obj),
        "developerPaths" => handle_developer_paths(raw, obj),
        "desktopFolders" => handle_desktop_folders(profile, raw, snapshot, obj),
        "networkProxy" => handle_proxy_read(raw, obj, false),
        "browserProxy" => handle_proxy_read(raw, obj, true),
        _ => Err(NEEDS_HOST),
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

fn handle_empty_browser_sites(
    profile: &Path,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    if !profile.is_absolute() {
        return Err(NEEDS_HOST);
    }
    if let Some(doc) = read_state_json(profile, "browser-origins.json")? {
        let obj = doc.as_object().ok_or(NEEDS_HOST)?;
        if obj.len() != 2 || json_i64_opt(obj.get("version")) != Some(1) {
            return Err(NEEDS_HOST);
        }
        let projects = obj
            .get("projects")
            .and_then(Value::as_object)
            .ok_or(NEEDS_HOST)?;
        // Non-empty grants support stateful `removeBrowserSite` revisions; let
        // the Node host own them when any grant exists.
        if !projects.is_empty() {
            return Err(NEEDS_HOST);
        }
    }
    Ok((json!({ "revision": 1, "sites": [] }), None))
}

fn handle_empty_brought_sites(
    profile: &Path,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    if !profile.is_absolute() {
        return Err(NEEDS_HOST);
    }
    if let Some(doc) = read_state_json(profile, "brought-sign-ins.json")? {
        let obj = doc.as_object().ok_or(NEEDS_HOST)?;
        if obj.len() != 2 || json_i64_opt(obj.get("version")) != Some(1) {
            return Err(NEEDS_HOST);
        }
        let sites = obj
            .get("sites")
            .and_then(Value::as_array)
            .ok_or(NEEDS_HOST)?;
        if !sites.is_empty() {
            return Err(NEEDS_HOST);
        }
    }
    Ok((json!({ "revision": 1, "sites": [] }), None))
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
    let profile_str = profile.to_str().ok_or(NEEDS_HOST)?;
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

fn handle_proxy_read(
    raw: &Value,
    data: &Map<String, Value>,
    browser: bool,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let key = if browser {
        "browserProxy"
    } else {
        "networkProxy"
    };
    let Some(stored) = raw.get(key) else {
        let mode = if browser { "follow" } else { "environment" };
        return Ok((json!({ "mode": mode }), None));
    };
    let obj = stored.as_object().ok_or(NEEDS_HOST)?;
    if obj.contains_key("sealedUrl") {
        // Sealed proxies hold encrypted credentials; delegate to Node host.
        return Err(NEEDS_HOST);
    }
    if browser && obj.get("mode").and_then(Value::as_str) == Some("direct") && obj.len() == 1 {
        return Ok((json!({ "mode": "direct" }), None));
    }
    let url = obj.get("url").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?;
    let endpoint = normalize_plain_proxy_endpoint(url).ok_or(NEEDS_HOST)?;
    if no_proxy.len() > MAX_PROXY_URL_CHARS || has_control_char(no_proxy) {
        return Err(NEEDS_HOST);
    }
    let mut out = Map::new();
    out.insert("mode".into(), Value::String("custom".into()));
    out.insert("url".into(), Value::String(endpoint));
    out.insert("noProxy".into(), Value::String(no_proxy.trim().to_owned()));
    out.insert("authenticated".into(), Value::Bool(false));
    if !browser && obj.get("applyToBrowser") == Some(&Value::Bool(true)) {
        out.insert("applyToBrowser".into(), Value::Bool(true));
    }
    Ok((Value::Object(out), None))
}

/// Normalizes a plain (unauthenticated, ASCII host) custom proxy URL to match
/// `endpointUrl()` (`protocol + "//" + host`), returning `None` on anything
/// ambiguous, authenticated, or non-ASCII so the caller delegates to Node.
fn normalize_plain_proxy_endpoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PROXY_URL_CHARS
        || !trimmed.is_ascii()
        || trimmed.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks" | "socks4" | "socks5"
    ) {
        return None;
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains('/') {
        return None;
    }
    // Delegate IPv6 literals or unusual forms to Node's URL parser.
    if authority.starts_with('[') || authority.contains(']') {
        return None;
    }
    let (host_raw, port_opt) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            let port: u16 = p.parse().ok()?;
            if port == 0 {
                return None;
            }
            (h, Some(port))
        }
        Some(_) => return None,
        None => (authority, None),
    };
    if host_raw.is_empty()
        || !host_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return None;
    }
    let host = host_raw.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    };
    let formatted_host = match port_opt {
        Some(port) if default_port != Some(port) => format!("{host}:{port}"),
        _ => host,
    };
    Some(format!("{scheme}://{formatted_host}"))
}

// ---------------------------------------------------------------------------
// Bounded read-only profile state readers for `remember*` actions
// ---------------------------------------------------------------------------

fn read_state_json(profile: &Path, file_name: &str) -> Result<Option<Value>, &'static str> {
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
    }
    let path = state_dir.join(file_name);
    let lmeta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_STATE_JSON_BYTES {
        return Err(NEEDS_HOST);
    }
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
    };
    let fmeta = file.metadata().map_err(|_| NEEDS_HOST)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_STATE_JSON_BYTES {
        return Err(NEEDS_HOST);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_STATE_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| NEEDS_HOST)?;
    if bytes.len() as u64 > MAX_STATE_JSON_BYTES {
        return Err(NEEDS_HOST);
    }
    let text = String::from_utf8(bytes).map_err(|_| NEEDS_HOST)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(trimmed)
        .map(Some)
        .map_err(|_| NEEDS_HOST)
}

fn load_listed_session_ids(profile: &Path) -> Result<HashSet<String>, &'static str> {
    let Some(doc) = read_state_json(profile, "sessions.json")? else {
        return Ok(HashSet::new());
    };
    let obj = doc.as_object().ok_or(NEEDS_HOST)?;
    if json_i64_opt(obj.get("version")) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let arr = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    let mut by_id: HashMap<&str, &Map<String, Value>> = HashMap::with_capacity(arr.len());
    for item in arr {
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        let id = rec.get("id").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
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
    let obj = doc.as_object().ok_or(NEEDS_HOST)?;
    if json_i64_opt(obj.get("version")) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    for item in arr {
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(path) = rec.get("path").and_then(Value::as_str) else {
            return Err(NEEDS_HOST);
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
