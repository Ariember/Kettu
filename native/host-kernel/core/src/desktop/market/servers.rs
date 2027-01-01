//! Local offline reads, authorization, and persisted mutations for `servers.*`,
//! `editBuiltin`, `avatars.*`, `add.*`, and validation guards for `nativeext.*`.
//!
//! Mirrors `native/desktop/preview/live-builtin-edits.ts`, `live-market-servers.ts`,
//! `live-market-add.ts`, and `live-market-nativeext.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::is_agent_id;

use super::builtin::{BuiltinFeatureFlags, apply_builtin_mcp_edit, profile_account_signed_in};
use super::catalog::{accept_staged_mcp_tools, handle_servers_detail, search_local_mcp_catalog};
use super::skills::apply_set_builtin_skill_enabled;
use super::storage::{
    MarketSettings, clear_market_oauth_for_server, current_epoch_ms, install_avatar_pack_folder,
    is_regular_single_link_file, is_symlink_or_reparse, load_avatar_packs, load_effective_settings,
    load_market_keys_summary, load_mcp_terminal_summary, load_profile_project_handles,
    market_keys_file_exists, mcp_terminal_app_label, prepare_settings_for_write, query_mcp_calls,
    random_hex_handle, read_checked_file, read_checked_json, read_skill_tree,
    remove_market_keys_for_server, remove_mcp_tools_server, update_market_keys_for_server,
    write_settings_json,
};
use super::text::{
    DYNAMIC_ISLAND_PLUGIN_ID, MAX_PATH_CHARS, MAX_SERVERS_QUERY_CHARS, MAX_URL_CHARS,
    REMOTE_DESKTOP_PLUGIN_ID, has_forbidden_chars, home_short, is_hex_prefixed_handle,
    is_kettu_builtin_group, is_real_agent, is_safe_mcp_id, is_valid_listing_id,
    is_valid_native_plugin_id, is_valid_skill_name, safe_folder_label, safe_token_label,
    sanitize_plain_text, strict_tool_name,
};

const MAX_CALLS: usize = 120;
const MCP_RUN_IDLE_MIN: u64 = 1;
const MCP_RUN_IDLE_MAX: u64 = 24 * 60;
const MCP_RUN_START_MIN: u64 = 5;
const MCP_RUN_START_MAX: u64 = 600;
const MAX_IMPORT_HANDLES: usize = 256;
const MAX_COMMAND_LINE_CHARS: usize = 2_048;
const MAX_HEADERS: usize = 32;
const MAX_HEADER_VALUE_CHARS: usize = 1_024;
const MAX_LOCAL_SERVER_JSON_BYTES: u64 = 131_072;
const MAX_WORKFLOW_YAML_BYTES: u64 = 131_072;
const MAX_STAGED_ADD_ITEMS: usize = 128;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
const WEEK_MS: i64 = 7 * DAY_MS;
const MONTH_MS: i64 = 30 * DAY_MS;

#[derive(Clone, Debug)]
struct StagedAddItem {
    kind: &'static str,
    name: String,
    slug: Option<String>,
    local_path: PathBuf,
    workflow_text: Option<String>,
}

fn staged_add_items() -> &'static Mutex<HashMap<String, StagedAddItem>> {
    static ITEMS: OnceLock<Mutex<HashMap<String, StagedAddItem>>> = OnceLock::new();
    ITEMS.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------------------
// `editBuiltin` (`native/desktop/preview/live-builtin-edits.ts`)
// ---------------------------------------------------------------------------

pub(crate) fn handle_edit_builtin(
    profile: &Path,
    settings: &MarketSettings,
    data: &Map<String, Value>,
) -> Result<(Value, Option<Value>), &'static str> {
    let op = data
        .get("operation")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match op {
        "agent" => {
            exact_keys(data, &["action", "operation", "agentId", "enabled"])?;
            let agent_id = data
                .get("agentId")
                .and_then(Value::as_str)
                .filter(|id| is_agent_id(id))
                .ok_or("invalid_request")?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;

            let mut next_raw = prepare_settings_for_write(profile, settings)?;
            let mcp = next_raw
                .entry("mcp".to_owned())
                .or_insert_with(|| json!({ "kettu": { "off": [] } }));
            let mcp_obj = mcp.as_object_mut().ok_or("request_failed")?;
            let kettu = mcp_obj
                .entry("kettu".to_owned())
                .or_insert_with(|| json!({ "off": [] }));
            let kettu_obj = kettu.as_object_mut().ok_or("request_failed")?;

            let mut off: Vec<String> = kettu_obj
                .get("off")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if enabled {
                off.retain(|id| id != agent_id);
            } else if !off.iter().any(|id| id == agent_id) {
                off.push(agent_id.to_owned());
            }
            kettu_obj.insert("off".to_owned(), json!(off));

            let next_val = Value::Object(next_raw);
            write_settings_json(profile, &next_val)?;
            Ok((json!({ "changed": true }), Some(next_val)))
        }
        "builtin" => {
            exact_keys(data, &["action", "operation", "name", "enabled"])?;
            let name = data
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| is_valid_skill_name(n))
                .ok_or("invalid_request")?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let next_val = apply_set_builtin_skill_enabled(profile, settings, name, enabled)?;
            Ok((json!({ "changed": true }), Some(next_val)))
        }
        "tool" => {
            exact_keys(data, &["action", "operation", "group", "name", "enabled"])?;
            let group = data
                .get("group")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_kettu_builtin_group(group)
                || !data.get("name").is_some_and(Value::is_string)
                || !data.get("enabled").is_some_and(Value::is_boolean)
            {
                return Err("invalid_request");
            }
            let signed_in = profile_account_signed_in(profile, settings);
            let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
            apply_builtin_mcp_edit(profile, settings, &flags, op, data)
        }
        "group" => {
            exact_keys(data, &["action", "operation", "group", "enabled"])?;
            let group = data
                .get("group")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_kettu_builtin_group(group) || !data.get("enabled").is_some_and(Value::is_boolean)
            {
                return Err("invalid_request");
            }
            let signed_in = profile_account_signed_in(profile, settings);
            let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
            apply_builtin_mcp_edit(profile, settings, &flags, op, data)
        }
        "preset" => {
            exact_keys(data, &["action", "operation", "preset"])?;
            let preset = data
                .get("preset")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !matches!(preset, "full" | "coding" | "minimal") {
                return Err("invalid_request");
            }
            let signed_in = profile_account_signed_in(profile, settings);
            let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
            apply_builtin_mcp_edit(profile, settings, &flags, op, data)
        }
        _ => Err("invalid_request"),
    }
}

// ---------------------------------------------------------------------------
// `servers.*` (`native/desktop/preview/live-market-servers.ts`)
// ---------------------------------------------------------------------------

pub(crate) fn handle_servers_action(
    profile: &Path,
    settings: &MarketSettings,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<Value>), &'static str> {
    match action {
        "servers.calls" => {
            exact_keys(
                data,
                &["action", "serverId", "failed", "range", "query", "limit"],
            )?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let failed = match data.get("failed") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("invalid_request"),
            };
            let range = match data.get("range") {
                None => "day",
                Some(Value::String(s))
                    if matches!(s.as_str(), "hour" | "day" | "week" | "month") =>
                {
                    s.as_str()
                }
                Some(_) => return Err("invalid_request"),
            };
            let query = match data.get("query") {
                None => String::new(),
                Some(Value::String(s)) if !has_forbidden_chars(s) => {
                    let trimmed = s.trim();
                    trimmed
                        .chars()
                        .take(MAX_SERVERS_QUERY_CHARS)
                        .collect::<String>()
                }
                Some(_) => return Err("invalid_request"),
            };
            let limit = match data.get("limit") {
                None => 80usize,
                Some(v) => {
                    let n = v.as_u64().ok_or("invalid_request")?;
                    let n = usize::try_from(n).map_err(|_| "invalid_request")?;
                    if !(1..=MAX_CALLS).contains(&n) {
                        return Err("invalid_request");
                    }
                    n
                }
            };
            let now_ms = current_epoch_ms();
            let window_ms = match range {
                "hour" => HOUR_MS,
                "week" => WEEK_MS,
                "month" => MONTH_MS,
                _ => DAY_MS,
            };
            let since_ms = now_ms.saturating_sub(window_ms);
            let records =
                query_mcp_calls(profile, server_id, failed, since_ms, &query, limit, now_ms)?;
            let calls: Vec<Value> = records
                .into_iter()
                .take(MAX_CALLS)
                .map(|call| {
                    let app_label = call
                        .app
                        .as_deref()
                        .and_then(mcp_terminal_app_label)
                        .map(ToOwned::to_owned);
                    let folder_label = call
                        .folder
                        .as_deref()
                        .map(safe_folder_label)
                        .filter(|s| !s.is_empty());
                    let error = call
                        .error
                        .as_deref()
                        .map(|e| sanitize_plain_text(e, 300))
                        .filter(|s| !s.is_empty());
                    json!({
                        "at": call.at,
                        "tool": sanitize_plain_text(&call.tool, 128),
                        "agentId": call.agent_id,
                        "inSession": call.session_id.is_some(),
                        "app": app_label,
                        "folderLabel": folder_label,
                        "ms": call.ms,
                        "bytes": call.bytes,
                        "result": call.result,
                        "error": error,
                    })
                })
                .collect();
            Ok((
                json!({
                    "action": "servers.calls",
                    "serverId": server_id,
                    "failed": failed,
                    "range": range,
                    "query": query,
                    "calls": calls,
                }),
                None,
            ))
        }
        "servers.uninstall" => {
            exact_keys(data, &["action", "serverId", "confirm"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            let Some(source) = settings.mcp_server_ids.get(server_id) else {
                return Err("not_found");
            };
            if source == "plugin" || server_id.starts_with("plugin:") {
                return Err("operation_restricted");
            }
            // Verify vault accessibility before mutating settings.json so a corrupt
            // or undecryptable market-keys.json never leaves partial state.
            if market_keys_file_exists(profile)? {
                let _ = load_market_keys_summary(profile)?;
            }
            let mut next_raw = prepare_settings_for_write(profile, settings)?;
            let arr = next_raw
                .get_mut("marketplace")
                .and_then(Value::as_object_mut)
                .and_then(|mp| mp.get_mut("mcp"))
                .and_then(Value::as_array_mut)
                .ok_or("not_found")?;
            let before = arr.len();
            arr.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(server_id));
            if arr.len() == before {
                return Err("not_found");
            }
            let next_val = Value::Object(next_raw);
            write_settings_json(profile, &next_val)?;
            let _ = remove_mcp_tools_server(profile, server_id);
            let _ = remove_market_keys_for_server(profile, server_id);
            Ok((
                json!({
                    "action": "servers.uninstall",
                    "serverId": server_id,
                    "removed": true,
                }),
                Some(next_val),
            ))
        }
        "servers.detail" => {
            exact_keys(data, &["action", "serverId", "refreshCatalog"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let refresh_catalog = match data.get("refreshCatalog") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("invalid_request"),
            };
            let reply = handle_servers_detail(profile, settings, server_id, refresh_catalog)?;
            Ok((reply, None))
        }
        "servers.search" => {
            exact_keys(data, &["action", "query"])?;
            let q = data
                .get("query")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if q.trim().is_empty() || q.len() > MAX_SERVERS_QUERY_CHARS || has_forbidden_chars(q) {
                return Err("invalid_request");
            }
            let items = search_local_mcp_catalog(profile, q, current_epoch_ms())?;
            Ok((
                json!({
                    "action": "servers.search",
                    "query": q.trim(),
                    "items": items,
                    "hasError": false,
                }),
                None,
            ))
        }
        "servers.community" => {
            exact_keys(data, &["action", "listingId", "refresh"])?;
            let listing_id = data
                .get("listingId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_valid_listing_id(listing_id) {
                return Err("invalid_request");
            }
            if let Some(v) = data.get("refresh")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            if !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "servers.install" => {
            exact_keys(
                data,
                &[
                    "action",
                    "serverId",
                    "agents",
                    "values",
                    "connectOAuth",
                    "detectSignIn",
                ],
            )?;
            validate_server_id_arg(data.get("serverId"))?;
            validate_server_agents_choice(data.get("agents"))?;
            validate_input_values(data.get("values"), false)?;
            for flag in ["connectOAuth", "detectSignIn"] {
                if let Some(v) = data.get(flag)
                    && !v.is_boolean()
                {
                    return Err("invalid_request");
                }
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "servers.installCommunity" => {
            exact_keys(
                data,
                &[
                    "action",
                    "listingId",
                    "agents",
                    "values",
                    "connectOAuth",
                    "detectSignIn",
                    "update",
                ],
            )?;
            let listing_id = data
                .get("listingId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_valid_listing_id(listing_id) {
                return Err("invalid_request");
            }
            validate_server_agents_choice(data.get("agents"))?;
            validate_input_values(data.get("values"), false)?;
            for flag in ["connectOAuth", "detectSignIn", "update"] {
                if let Some(v) = data.get(flag)
                    && !v.is_boolean()
                {
                    return Err("invalid_request");
                }
            }
            if !settings.cloud_enabled || settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "servers.setOn" => {
            exact_keys(data, &["action", "serverId", "on"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let on = data
                .get("on")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            mutate_installed_server(profile, settings, server_id, |obj| {
                obj.insert("on".to_owned(), Value::Bool(on));
                Ok(())
            })
        }
        "servers.setAgents" => {
            exact_keys(data, &["action", "serverId", "agents"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let agents_val = parse_server_agents_value(data.get("agents"))?;
            mutate_installed_server(profile, settings, server_id, |obj| {
                obj.insert("agents".to_owned(), agents_val);
                Ok(())
            })
        }
        "servers.setToolOff" => {
            exact_keys(data, &["action", "serverId", "toolName", "off"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let tool = data
                .get("toolName")
                .and_then(Value::as_str)
                .and_then(strict_tool_name)
                .ok_or("invalid_request")?;
            let off = data
                .get("off")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            mutate_installed_server(profile, settings, server_id, |obj| {
                let mut list: Vec<String> = obj
                    .get("toolsOff")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                list.retain(|item| item != tool);
                if off {
                    list.push(tool.to_owned());
                }
                if list.is_empty() {
                    obj.remove("toolsOff");
                } else {
                    obj.insert("toolsOff".to_owned(), json!(list));
                }
                Ok(())
            })
        }
        "servers.setRun" => {
            exact_keys(
                data,
                &["action", "serverId", "mode", "idleMinutes", "startSeconds"],
            )?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let mode = match data.get("mode") {
                None => None,
                Some(v) => match v.as_str() {
                    Some(m @ ("session" | "folder" | "all" | "agent")) => Some(m),
                    _ => return Err("invalid_request"),
                },
            };
            let idle = match data.get("idleMinutes") {
                None => None,
                Some(v) => {
                    let n = v.as_u64().ok_or("invalid_request")?;
                    if !(MCP_RUN_IDLE_MIN..=MCP_RUN_IDLE_MAX).contains(&n) {
                        return Err("invalid_request");
                    }
                    Some(n)
                }
            };
            let start = match data.get("startSeconds") {
                None => None,
                Some(v) => {
                    let n = v.as_u64().ok_or("invalid_request")?;
                    if !(MCP_RUN_START_MIN..=MCP_RUN_START_MAX).contains(&n) {
                        return Err("invalid_request");
                    }
                    Some(n)
                }
            };
            mutate_installed_server(profile, settings, server_id, |obj| {
                let mut merged = obj
                    .get("run")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let Some(m) = mode {
                    merged.insert("mode".to_owned(), Value::String(m.to_owned()));
                }
                if let Some(i) = idle {
                    merged.insert("idleMinutes".to_owned(), json!(i));
                }
                if let Some(s) = start {
                    merged.insert("startSeconds".to_owned(), json!(s));
                }
                if merged.get("mode").and_then(Value::as_str) == Some("session") {
                    merged.remove("mode");
                }
                if merged.get("idleMinutes").and_then(Value::as_u64) == Some(15) {
                    merged.remove("idleMinutes");
                }
                let def_start = if obj
                    .get("spec")
                    .and_then(|s| s.get("type"))
                    .and_then(Value::as_str)
                    == Some("http")
                {
                    60
                } else {
                    30
                };
                if merged.get("startSeconds").and_then(Value::as_u64) == Some(def_start) {
                    merged.remove("startSeconds");
                }
                if merged.is_empty() {
                    obj.remove("run");
                } else {
                    obj.insert("run".to_owned(), Value::Object(merged));
                }
                Ok(())
            })
        }
        "servers.setTerminal" => {
            exact_keys(data, &["action", "serverId", "terminal"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let terminal = data
                .get("terminal")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            mutate_installed_server(profile, settings, server_id, |obj| {
                obj.insert("terminal".to_owned(), Value::Bool(terminal));
                Ok(())
            })
        }
        "servers.setProjects" => {
            exact_keys(data, &["action", "serverId", "mode", "projectHandles"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let mode = data
                .get("mode")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !matches!(mode, "all" | "only" | "except") {
                return Err("invalid_request");
            }
            let next_projects = if mode == "all" {
                None
            } else {
                let handles = data
                    .get("projectHandles")
                    .and_then(Value::as_array)
                    .ok_or("invalid_request")?;
                if handles.len() > 200 {
                    return Err("invalid_request");
                }
                let known: HashMap<String, String> = load_profile_project_handles(profile)?
                    .into_iter()
                    .map(|(h, _, p)| (h, p))
                    .collect();
                let mut paths = Vec::new();
                let mut seen = HashSet::new();
                for h in handles {
                    let s = h.as_str().ok_or("invalid_request")?;
                    if !is_hex_prefixed_handle(s, "srvproj_") {
                        return Err("invalid_request");
                    }
                    let resolved = known.get(s).ok_or("not_found")?;
                    if seen.insert(resolved.clone()) {
                        paths.push(resolved.clone());
                    }
                }
                Some(json!({ "mode": mode, "paths": paths }))
            };
            mutate_installed_server(profile, settings, server_id, |obj| {
                match next_projects {
                    Some(v) => {
                        obj.insert("projects".to_owned(), v);
                    }
                    None => {
                        obj.remove("projects");
                    }
                }
                Ok(())
            })
        }
        "servers.setEndpoint" => {
            exact_keys(
                data,
                &[
                    "action",
                    "serverId",
                    "commandLine",
                    "url",
                    "headers",
                    "detectSignIn",
                ],
            )?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if let Some(v) = data.get("detectSignIn")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            mutate_installed_server(profile, settings, server_id, |obj| {
                let manual = obj
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("manual")
                    == "manual";
                let spec = obj
                    .get_mut("spec")
                    .and_then(Value::as_object_mut)
                    .ok_or("request_failed")?;
                match spec.get("type").and_then(Value::as_str) {
                    Some("stdio") => {
                        let cmd_line = data
                            .get("commandLine")
                            .and_then(Value::as_str)
                            .ok_or("invalid_request")?;
                        if cmd_line.is_empty()
                            || cmd_line.len() > MAX_COMMAND_LINE_CHARS
                            || cmd_line.contains('\0')
                            || cmd_line.contains('\r')
                            || cmd_line.contains('\n')
                        {
                            return Err("invalid_request");
                        }
                        let words = split_shell_words(cmd_line).ok_or("invalid_request")?;
                        if words.is_empty() || words[0].is_empty() {
                            return Err("invalid_request");
                        }
                        spec.insert("command".to_owned(), Value::String(words[0].clone()));
                        spec.insert("args".to_owned(), json!(&words[1..]));
                        Ok(())
                    }
                    Some("http") => {
                        if !manual {
                            return Err("operation_restricted");
                        }
                        let raw_url = data
                            .get("url")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .ok_or("invalid_request")?;
                        if raw_url.is_empty()
                            || raw_url.len() > MAX_URL_CHARS
                            || has_forbidden_chars(raw_url)
                            || !(raw_url.starts_with("https://") || raw_url.starts_with("http://"))
                        {
                            return Err("invalid_request");
                        }
                        let mut static_headers = Vec::new();
                        if let Some(raw_headers) = data.get("headers") {
                            let arr = raw_headers.as_array().ok_or("invalid_request")?;
                            if arr.len() > MAX_HEADERS {
                                return Err("invalid_request");
                            }
                            for item in arr {
                                let hobj = item.as_object().ok_or("invalid_request")?;
                                let name = hobj
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .ok_or("invalid_request")?;
                                let val = hobj
                                    .get("value")
                                    .and_then(Value::as_str)
                                    .ok_or("invalid_request")?;
                                if val.len() > MAX_HEADER_VALUE_CHARS
                                    || val.contains('\0')
                                    || val.contains('\r')
                                    || val.contains('\n')
                                {
                                    return Err("invalid_request");
                                }
                                if name.is_empty() {
                                    continue;
                                }
                                if !is_valid_http_header_name(name) {
                                    return Err("invalid_request");
                                }
                                static_headers.push(json!({ "name": name, "value": val }));
                            }
                        }
                        let mut merged_headers: Vec<Value> = spec
                            .get("headers")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter(|h| {
                                        h.get("input").and_then(Value::as_bool) == Some(true)
                                    })
                                    .cloned()
                                    .collect()
                            })
                            .unwrap_or_default();
                        // Endpoint edits must never redirect an existing secret.
                        if spec.get("url").and_then(Value::as_str) != Some(raw_url)
                            && !merged_headers.is_empty()
                            && load_market_keys_summary(profile)?
                                .keys_set
                                .contains_key(server_id)
                        {
                            return Err("operation_restricted");
                        }
                        merged_headers.extend(static_headers);
                        spec.insert("url".to_owned(), Value::String(raw_url.to_owned()));
                        spec.insert("headers".to_owned(), Value::Array(merged_headers));
                        Ok(())
                    }
                    _ => Err("request_failed"),
                }
            })
        }
        "servers.setKeys" => {
            exact_keys(data, &["action", "serverId", "values"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let updates = parse_input_values_patch(data.get("values"))?;
            if updates.is_empty() {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            let server = settings
                .mcp_servers
                .iter()
                .find(|s| s.id == server_id)
                .ok_or("not_found")?;
            if server.source == "plugin" || server.id.starts_with("plugin:") {
                return Err("operation_restricted");
            }
            let declared: HashSet<&str> = server
                .spec
                .inputs()
                .iter()
                .map(|i| i.name.as_str())
                .collect();
            for (name, _) in &updates {
                if !declared.contains(name.as_str()) {
                    return Err("invalid_request");
                }
            }
            update_market_keys_for_server(profile, server_id, &updates)?;
            let reply = handle_servers_detail(profile, settings, server_id, false)?;
            Ok((reply, None))
        }
        "servers.acceptTools" => {
            exact_keys(data, &["action", "serverId", "handle", "names", "confirm"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let names = data
                .get("names")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_hex_prefixed_handle(handle, "srvdiff_")
                || names.is_empty()
            {
                return Err("invalid_request");
            }
            let mut parsed_names = Vec::with_capacity(names.len());
            for item in names {
                let s = item
                    .as_str()
                    .and_then(strict_tool_name)
                    .ok_or("invalid_request")?;
                parsed_names.push(s.to_owned());
            }
            accept_staged_mcp_tools(profile, settings, server_id, handle, &parsed_names)?;
            let reply = handle_servers_detail(profile, settings, server_id, false)?;
            Ok((reply, None))
        }
        "servers.oauthDisconnect" => {
            exact_keys(data, &["action", "serverId", "confirm"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            let server = settings
                .mcp_servers
                .iter()
                .find(|s| s.id == server_id)
                .ok_or("not_found")?;
            if !server.spec.has_oauth() {
                return Err("operation_restricted");
            }
            clear_market_oauth_for_server(profile, server_id)?;
            let reply = handle_servers_detail(profile, settings, server_id, false)?;
            Ok((reply, None))
        }
        "servers.stop" => {
            exact_keys(data, &["action", "serverId", "instanceHandle"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let handle = data
                .get("instanceHandle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "srvinst_") {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            super::instances::stop(profile, server_id, handle)?;
            Ok((
                handle_servers_detail(profile, settings, server_id, false)?,
                None,
            ))
        }
        "servers.bundleCommit" => {
            exact_keys(data, &["action", "handle", "agents", "values", "confirm"])?;
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_hex_prefixed_handle(handle, "srvbun_")
            {
                return Err("invalid_request");
            }
            validate_server_agents_choice(data.get("agents"))?;
            Err("not_found")
        }
        "servers.bundleCancel" => {
            exact_keys(data, &["action", "handle"])?;
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "srvbun_") {
                return Err("invalid_request");
            }
            Err("not_found")
        }
        "servers.terminalList" => {
            exact_keys(data, &["action"])?;
            let (rows, _) = load_mcp_terminal_summary(profile)?;
            Ok((
                json!({
                    "action": "servers.terminalList",
                    "rows": rows,
                }),
                None,
            ))
        }
        "servers.terminalOn" => {
            exact_keys(data, &["action", "target", "planHandle", "confirm"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let plan = data
                .get("planHandle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_terminal_target(target)
                || !is_hex_prefixed_handle(plan, "srvterm_")
            {
                return Err("invalid_request");
            }
            Err("not_found")
        }
        "servers.terminalOff" => {
            exact_keys(data, &["action", "target", "confirm"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_terminal_target(target)
            {
                return Err("invalid_request");
            }
            Err("request_failed")
        }
        "servers.terminalBackups" => {
            exact_keys(data, &["action", "target"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_terminal_target(target) {
                return Err("invalid_request");
            }
            Ok((
                json!({
                    "action": "servers.terminalBackups",
                    "target": target,
                    "backups": [],
                }),
                None,
            ))
        }
        "servers.terminalPlan" | "servers.terminalOffPlan" | "servers.terminalDrift" => {
            exact_keys(data, &["action", "target"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_terminal_target(target) {
                return Err("invalid_request");
            }
            Err("request_failed")
        }
        "servers.terminalResolve" => {
            exact_keys(data, &["action", "target", "choices", "confirm"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let choices = data
                .get("choices")
                .and_then(Value::as_object)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_terminal_target(target)
                || choices.is_empty()
                || choices.len() > 200
            {
                return Err("invalid_request");
            }
            for (k, v) in choices {
                if k.is_empty()
                    || k.len() > 128
                    || has_forbidden_chars(k)
                    || !matches!(v.as_str(), Some("file" | "kettu"))
                {
                    return Err("invalid_request");
                }
            }
            Err("request_failed")
        }
        "servers.terminalRestore" => {
            exact_keys(data, &["action", "target", "backupId", "confirm"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let backup_id = data
                .get("backupId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if let Some(conf) = data.get("confirm")
                && conf.as_bool() != Some(true)
            {
                return Err("invalid_request");
            }
            if !is_terminal_target(target) || !is_valid_backup_id(backup_id) {
                return Err("invalid_request");
            }
            Err("not_found")
        }
        "servers.checkUpdate" | "servers.logs" => {
            exact_keys(data, &["action", "serverId"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            Err("request_failed")
        }
        "servers.bundlePrepare" => Err("request_failed"),
        _ => Err("unsupported_op"),
    }
}

pub(super) fn mutate_installed_server<F>(
    profile: &Path,
    settings: &MarketSettings,
    server_id: &str,
    mutate: F,
) -> Result<(Value, Option<Value>), &'static str>
where
    F: FnOnce(&mut Map<String, Value>) -> Result<(), &'static str>,
{
    let Some(source) = settings.mcp_server_ids.get(server_id) else {
        return Err("not_found");
    };
    if source == "plugin" || server_id.starts_with("plugin:") {
        return Err("operation_restricted");
    }
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("mcp"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;
    let target = arr
        .iter_mut()
        .find_map(|entry| {
            let obj = entry.as_object_mut()?;
            (obj.get("id").and_then(Value::as_str) == Some(server_id)).then_some(obj)
        })
        .ok_or("not_found")?;
    mutate(target)?;

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    let updated = load_effective_settings(profile, &next_val)?;
    let detail = handle_servers_detail(profile, &updated, server_id, false)?;
    Ok((detail, Some(next_val)))
}

// ---------------------------------------------------------------------------
// `avatars.*` and `add.*` (`native/desktop/preview/live-market-add.ts`)
// ---------------------------------------------------------------------------

pub(crate) fn handle_add_or_avatars_action(
    profile: &Path,
    settings: &MarketSettings,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<Value>), &'static str> {
    let allowed: &[&str] = match action {
        "avatars.state" => &["action"],
        "avatars.installFolder" => &["action", "path"],
        "add.inspectGithub" => &["action", "url"],
        "add.inspectLocal" => &["action", "path"],
        "add.releaseLocal" => &["action"],
        "add.installWorkflow" => &["action", "handle"],
        "add.prepareLocalMcp" => &["action", "handle"],
        "add.importAgentsScan" => &["action"],
        "add.importAgentsApply" => &["action", "mcpHandles", "skillHandles"],
        _ => return Err("invalid_request"),
    };
    exact_keys(data, allowed)?;

    match action {
        "avatars.state" => {
            let packs = load_avatar_packs(profile, &settings.locale)?;
            let wire_packs: Vec<Value> = packs
                .into_iter()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "version": p.version,
                    })
                })
                .collect();
            Ok((
                json!({
                    "action": "avatars.state",
                    "packs": wire_packs,
                }),
                None,
            ))
        }
        "avatars.installFolder" => {
            let p = data
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or("invalid_request")?;
            if p.is_empty()
                || p.len() > MAX_PATH_CHARS
                || has_forbidden_chars(p)
                || !Path::new(p).is_absolute()
            {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            let installed = install_avatar_pack_folder(profile, Path::new(p), &settings.locale)?;
            let packs = load_avatar_packs(profile, &settings.locale)?;
            let wire_packs: Vec<Value> = packs
                .into_iter()
                .map(|pk| {
                    json!({
                        "id": pk.id,
                        "name": pk.name,
                        "version": pk.version,
                    })
                })
                .collect();
            Ok((
                json!({
                    "action": "avatars.installFolder",
                    "pack": {
                        "id": installed.id,
                        "name": installed.name,
                        "version": installed.version,
                    },
                    "packs": wire_packs,
                }),
                None,
            ))
        }
        "add.inspectLocal" => {
            let p = data
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or("invalid_request")?;
            if p.is_empty()
                || p.len() > MAX_PATH_CHARS
                || has_forbidden_chars(p)
                || !Path::new(p).is_absolute()
            {
                return Err("invalid_request");
            }
            let reply = inspect_local_add_path(Path::new(p))?;
            Ok((reply, None))
        }
        "add.releaseLocal" => {
            if let Ok(mut guard) = staged_add_items().lock() {
                guard.clear();
            }
            Ok((
                json!({
                    "action": "add.releaseLocal",
                    "released": true,
                }),
                None,
            ))
        }
        "add.inspectGithub" => {
            let url = data
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or("invalid_request")?;
            if url.is_empty() || url.len() > MAX_URL_CHARS || has_forbidden_chars(url) {
                return Err("invalid_request");
            }
            Err("request_failed")
        }
        "add.installWorkflow" => {
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "additem_") {
                return Err("invalid_request");
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            let staged = {
                let mut guard = staged_add_items().lock().map_err(|_| "request_failed")?;
                guard.remove(handle)
            }
            .ok_or("not_found")?;
            if staged.kind != "workflow" {
                return Err("invalid_request");
            }
            let text = staged.workflow_text.ok_or("request_failed")?;
            let slug = staged
                .slug
                .filter(|s| is_valid_skill_name(s))
                .unwrap_or_else(|| "workflow".to_owned());
            let wf_dir = profile.join("workflows");
            fs::create_dir_all(&wf_dir).map_err(|_| "request_failed")?;
            let mut candidate = slug.clone();
            let mut suffix = 2usize;
            while wf_dir.join(format!("{candidate}.yaml")).exists() {
                candidate = format!("{slug}-{suffix}");
                suffix += 1;
                if suffix > 500 {
                    return Err("conflict");
                }
            }
            let target = wf_dir.join(format!("{candidate}.yaml"));
            fs::write(&target, text.as_bytes()).map_err(|_| "request_failed")?;
            Ok((
                json!({
                    "action": "add.installWorkflow",
                    "workflowId": candidate,
                    "name": staged.name,
                }),
                None,
            ))
        }
        "add.prepareLocalMcp" => {
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "additem_") {
                return Err("invalid_request");
            }
            let staged = {
                let guard = staged_add_items().lock().map_err(|_| "request_failed")?;
                guard.get(handle).cloned()
            }
            .ok_or("not_found")?;
            if staged.kind != "mcp-server" {
                return Err("invalid_request");
            }
            let raw = read_checked_json(&staged.local_path, MAX_LOCAL_SERVER_JSON_BYTES)?
                .ok_or("not_found")?;
            let text = extract_paste_text_from_server_json(&raw).ok_or("invalid_request")?;
            Ok((
                json!({
                    "action": "add.prepareLocalMcp",
                    "text": text,
                }),
                None,
            ))
        }
        "add.importAgentsScan" => Ok((
            json!({
                "action": "add.importAgentsScan",
                "canEdit": !settings.hosting_enabled,
                "mcp": [],
                "skills": [],
                "fileErrors": [],
                "total": 0,
                "selectableCount": 0,
            }),
            None,
        )),
        "add.importAgentsApply" => {
            let mcp_raw = data.get("mcpHandles").and_then(Value::as_array);
            let skill_raw = data.get("skillHandles").and_then(Value::as_array);
            if data.get("mcpHandles").is_some() && mcp_raw.is_none()
                || data.get("skillHandles").is_some() && skill_raw.is_none()
            {
                return Err("invalid_request");
            }
            let mcp_len = mcp_raw.map_or(0, Vec::len);
            let skill_len = skill_raw.map_or(0, Vec::len);
            if mcp_len + skill_len == 0
                || mcp_len > MAX_IMPORT_HANDLES
                || skill_len > MAX_IMPORT_HANDLES
            {
                return Err("invalid_request");
            }
            if let Some(arr) = mcp_raw {
                for h in arr {
                    if !h
                        .as_str()
                        .is_some_and(|s| is_hex_prefixed_handle(s, "agtmcp_"))
                    {
                        return Err("invalid_request");
                    }
                }
            }
            if let Some(arr) = skill_raw {
                for h in arr {
                    if !h
                        .as_str()
                        .is_some_and(|s| is_hex_prefixed_handle(s, "agtskill_"))
                    {
                        return Err("invalid_request");
                    }
                }
            }
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            Err("not_found")
        }
        _ => Err("invalid_request"),
    }
}

// ---------------------------------------------------------------------------
// `nativeext.*` (`native/desktop/preview/live-market-nativeext.ts`)
// ---------------------------------------------------------------------------

pub(crate) fn guard_nativeext_action(
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<Value>), &'static str> {
    match action {
        "nativeext.overview" => {
            exact_keys(data, &["action"])?;
            Err("unsupported_op")
        }
        "nativeext.detail" | "nativeext.restart" | "nativeext.rollback" => {
            exact_keys(data, &["action", "pluginId"])?;
            parse_native_plugin_id(data.get("pluginId"))?;
            Err("unsupported_op")
        }
        "nativeext.install" => {
            exact_keys(data, &["action", "pluginId", "confirmed", "acceptRecall"])?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            parse_optional_recall_id(data.get("acceptRecall"))?;
            parse_native_plugin_id(data.get("pluginId"))?;
            Err("unsupported_op")
        }
        "nativeext.setEnabled" => {
            exact_keys(data, &["action", "pluginId", "enabled", "acceptRecall"])?;
            if !data.get("enabled").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            parse_optional_recall_id(data.get("acceptRecall"))?;
            parse_native_plugin_id(data.get("pluginId"))?;
            Err("unsupported_op")
        }
        "nativeext.checkUpdates" => {
            exact_keys(data, &["action", "pluginId"])?;
            if let Some(pid) = data.get("pluginId") {
                parse_native_plugin_id(Some(pid))?;
            }
            Err("unsupported_op")
        }
        "nativeext.update" => {
            exact_keys(data, &["action", "pluginId", "forceDisconnect"])?;
            if let Some(v) = data.get("forceDisconnect")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            parse_native_plugin_id(data.get("pluginId"))?;
            Err("unsupported_op")
        }
        "nativeext.deferUpdate" => {
            exact_keys(data, &["action", "pluginId", "defer"])?;
            if !data.get("defer").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            parse_native_plugin_id(data.get("pluginId"))?;
            Err("unsupported_op")
        }
        "nativeext.uninstall" => {
            exact_keys(data, &["action", "pluginId", "confirmed"])?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            parse_native_plugin_id(data.get("pluginId"))?;
            Err("unsupported_op")
        }
        "nativeext.updateSettings" => {
            exact_keys(
                data,
                &["action", "pluginId", "updates", "planLimits", "islandStyle"],
            )?;
            let pid = parse_native_plugin_id(data.get("pluginId"))?;
            if pid != DYNAMIC_ISLAND_PLUGIN_ID {
                return Err("operation_restricted");
            }
            let has_updates = data.contains_key("updates");
            let has_plan_limits = data.contains_key("planLimits");
            let has_island_style = data.contains_key("islandStyle");
            if !has_updates && !has_plan_limits && !has_island_style {
                return Err("invalid_request");
            }
            if has_updates && !data["updates"].is_boolean() {
                return Err("invalid_request");
            }
            if has_plan_limits && !data["planLimits"].is_boolean() {
                return Err("invalid_request");
            }
            if has_island_style
                && !matches!(
                    data["islandStyle"].as_str(),
                    Some("auto" | "notch" | "pill")
                )
            {
                return Err("invalid_request");
            }
            Err("unsupported_op")
        }
        "nativeext.probePermissions" => {
            exact_keys(data, &["action", "pluginId"])?;
            let pid = parse_native_plugin_id(data.get("pluginId"))?;
            if pid != REMOTE_DESKTOP_PLUGIN_ID {
                return Err("operation_restricted");
            }
            Err("unsupported_op")
        }
        "nativeext.requestPermission" => {
            exact_keys(data, &["action", "pluginId", "permission"])?;
            let pid = parse_native_plugin_id(data.get("pluginId"))?;
            if pid != REMOTE_DESKTOP_PLUGIN_ID {
                return Err("operation_restricted");
            }
            if !matches!(
                data.get("permission").and_then(Value::as_str),
                Some("screenRecording" | "accessibility")
            ) {
                return Err("invalid_request");
            }
            Err("unsupported_op")
        }
        _ => Err("invalid_request"),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(crate) fn exact_keys(data: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in data.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn validate_server_id_arg(value: Option<&Value>) -> Result<&str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_safe_mcp_id(s) {
        return Err("invalid_request");
    }
    Ok(s)
}

fn validate_server_agents_choice(value: Option<&Value>) -> Result<(), &'static str> {
    match value {
        None => Ok(()),
        Some(Value::String(s)) if s == "all" => Ok(()),
        Some(Value::Array(arr)) if arr.len() <= 64 => {
            for item in arr {
                let id = item.as_str().ok_or("invalid_request")?;
                if !is_real_agent(id) {
                    return Err("invalid_request");
                }
            }
            Ok(())
        }
        _ => Err("invalid_request"),
    }
}

fn validate_input_values(value: Option<&Value>, allow_null: bool) -> Result<usize, &'static str> {
    let Some(v) = value else {
        return Ok(0);
    };
    let obj = v.as_object().ok_or("invalid_request")?;
    if obj.len() > 64 {
        return Err("invalid_request");
    }
    for (key, val) in obj {
        if key.is_empty() || key.len() > 128 || has_forbidden_chars(key) {
            return Err("invalid_request");
        }
        if val.is_null() {
            if !allow_null {
                return Err("invalid_request");
            }
            continue;
        }
        let s = val.as_str().ok_or("invalid_request")?;
        if s.len() > 8192 || s.contains('\0') || s.contains('\r') || s.contains('\n') {
            return Err("invalid_request");
        }
    }
    Ok(obj.len())
}

fn is_terminal_target(target: &str) -> bool {
    if let Some(app) = target.strip_prefix("app:") {
        return mcp_terminal_app_label(app).is_some();
    }
    is_real_agent(target)
}

fn is_valid_backup_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=160).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b':' | b'-'))
}

fn parse_native_plugin_id(value: Option<&Value>) -> Result<&str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_valid_native_plugin_id(s) {
        return Err("invalid_request");
    }
    Ok(s)
}

fn parse_optional_recall_id(value: Option<&Value>) -> Result<(), &'static str> {
    let Some(v) = value else {
        return Ok(());
    };
    let s = v.as_str().ok_or("invalid_request")?;
    if safe_token_label(s, 128).is_none() {
        return Err("invalid_request");
    }
    Ok(())
}

fn parse_server_agents_value(value: Option<&Value>) -> Result<Value, &'static str> {
    match value {
        Some(Value::String(s)) if s == "all" => Ok(Value::String("all".to_owned())),
        Some(Value::Array(arr)) if arr.len() <= 64 => {
            let mut out = Vec::with_capacity(arr.len());
            let mut seen = HashSet::new();
            for item in arr {
                let id = item.as_str().ok_or("invalid_request")?;
                if !is_real_agent(id) {
                    return Err("invalid_request");
                }
                if seen.insert(id) {
                    out.push(Value::String(id.to_owned()));
                }
            }
            Ok(Value::Array(out))
        }
        _ => Err("invalid_request"),
    }
}

fn parse_input_values_patch(
    value: Option<&Value>,
) -> Result<Vec<(String, Option<String>)>, &'static str> {
    let obj = value.and_then(Value::as_object).ok_or("invalid_request")?;
    if obj.len() > 64 {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(obj.len());
    for (key, val) in obj {
        if key.is_empty() || key.len() > 128 || has_forbidden_chars(key) {
            return Err("invalid_request");
        }
        if val.is_null() {
            out.push((key.clone(), None));
            continue;
        }
        let s = val.as_str().ok_or("invalid_request")?;
        if s.is_empty()
            || s.len() > 8192
            || s.contains('\0')
            || s.contains('\r')
            || s.contains('\n')
        {
            return Err("invalid_request");
        }
        out.push((key.clone(), Some(s.to_owned())));
    }
    Ok(out)
}

pub(crate) fn split_shell_words(input: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if q == '"' && ch == '\\' {
                let next = chars.next()?;
                current.push(next);
                continue;
            }
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                in_word = true;
            }
            '\\' => {
                let next = chars.next()?;
                current.push(next);
                in_word = true;
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

fn is_valid_http_header_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes.iter().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    *b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn extract_paste_text_from_server_json(raw: &Value) -> Option<String> {
    let obj = raw.as_object()?;
    if let Some(mcp_servers) = obj.get("mcpServers").and_then(Value::as_object) {
        return serde_json::to_string(&json!({ "mcpServers": mcp_servers })).ok();
    }
    if let Some(remotes) = obj.get("remotes").and_then(Value::as_array) {
        for remote in remotes {
            if let Some(url) = remote.get("url").and_then(Value::as_str).map(str::trim)
                && (url.starts_with("https://") || url.starts_with("http://"))
                && !url.contains('@')
            {
                if remote["type"] == "sse" || remote["transport"] == "sse" {
                    let name = obj.get("name").and_then(Value::as_str).unwrap_or("server");
                    return Some(
                        json!({"mcpServers":{(name):{"type":"sse","url":url}}}).to_string(),
                    );
                }
                return Some(url.to_owned());
            }
        }
    }
    if let Some(packages) = obj.get("packages").and_then(Value::as_array) {
        for pkg in packages {
            let Some(pobj) = pkg.as_object() else {
                continue;
            };
            let id = pobj
                .get("identifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if id.is_empty()
                || id.chars().any(|c| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ';' | '&' | '|' | '<' | '>')
                })
            {
                continue;
            }
            let rtype = pobj
                .get("registryType")
                .or_else(|| pobj.get("registry_type"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if rtype == "npm" {
                return Some(format!("npx -y {id}"));
            }
            if rtype == "pypi" {
                return Some(format!("uvx {id}"));
            }
        }
    }
    None
}

fn slugify_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let clipped = &trimmed[..trimmed.len().min(60)];
    if clipped.is_empty() {
        "workflow".to_owned()
    } else {
        clipped.to_owned()
    }
}

fn inspect_local_add_path(path: &Path) -> Result<Value, &'static str> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }

    let mut items = Vec::new();
    let mut staged_batch = Vec::new();
    let path_str = path.to_string_lossy().into_owned();

    if meta.is_file() {
        if !is_regular_single_link_file(&meta) {
            return Err("operation_restricted");
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext == "yaml" || ext == "yml" {
            if let Some(bytes) = read_checked_file(path, MAX_WORKFLOW_YAML_BYTES)?
                && let Ok(text) = String::from_utf8(bytes)
                && text.contains("format:")
                && text.contains("steps:")
            {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("workflow");
                let slug = slugify_name(stem);
                let handle = random_hex_handle("additem")?;
                staged_batch.push((
                    handle.clone(),
                    StagedAddItem {
                        kind: "workflow",
                        name: sanitize_plain_text(stem, 120),
                        slug: Some(slug.clone()),
                        local_path: path.to_path_buf(),
                        workflow_text: Some(text),
                    },
                ));
                items.push(json!({
                    "handle": handle,
                    "key": format!("workflow:{slug}"),
                    "kind": "workflow",
                    "name": sanitize_plain_text(stem, 120),
                    "slug": slug,
                    "version": Value::Null,
                    "description": "",
                    "subpath": "",
                    "githubUrl": Value::Null,
                    "localPath": path_str,
                    "localPathShort": home_short(&path_str),
                    "unpackedFromShort": Value::Null,
                    "isFile": true,
                    "isMcpb": false,
                    "installName": Value::Null,
                    "valid": true,
                    "problem": Value::Null,
                    "summary": {
                        "script": false,
                        "tools": 0,
                        "views": 0,
                        "permissionsCount": 0,
                        "steps": 0,
                        "waits": 0,
                        "fileCount": 1,
                        "bytes": meta.len(),
                    },
                }));
            }
        } else if ext == "json"
            && let Some(raw) = read_checked_json(path, MAX_LOCAL_SERVER_JSON_BYTES)?
            && extract_paste_text_from_server_json(&raw).is_some()
        {
            let name = raw
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| path.file_stem().and_then(|s| s.to_str()))
                .unwrap_or("server");
            let handle = random_hex_handle("additem")?;
            staged_batch.push((
                handle.clone(),
                StagedAddItem {
                    kind: "mcp-server",
                    name: sanitize_plain_text(name, 120),
                    slug: None,
                    local_path: path.to_path_buf(),
                    workflow_text: None,
                },
            ));
            items.push(json!({
                "handle": handle,
                "key": format!("mcp-server:{name}"),
                "kind": "mcp-server",
                "name": sanitize_plain_text(name, 120),
                "slug": Value::Null,
                "version": raw.get("version").and_then(Value::as_str),
                "description": sanitize_plain_text(raw.get("description").and_then(Value::as_str).unwrap_or(""), 400),
                "subpath": "",
                "githubUrl": Value::Null,
                "localPath": path_str,
                "localPathShort": home_short(&path_str),
                "unpackedFromShort": Value::Null,
                "isFile": true,
                "isMcpb": false,
                "installName": Value::Null,
                "valid": true,
                "problem": Value::Null,
                "summary": {
                    "script": false,
                    "tools": 0,
                    "views": 0,
                    "permissionsCount": 0,
                    "steps": 0,
                    "waits": 0,
                    "fileCount": 1,
                    "bytes": meta.len(),
                },
            }));
        }
    } else if meta.is_dir() {
        if let Some(tree) = read_skill_tree(path)? {
            let valid = is_valid_skill_name(&tree.name);
            let total_bytes: u64 = tree.files.iter().map(|f| f.size).sum();
            items.push(json!({
                "handle": Value::Null,
                "key": format!("skill:{}", tree.name),
                "kind": "skill",
                "name": sanitize_plain_text(&tree.name, 120),
                "slug": Value::Null,
                "version": Value::Null,
                "description": sanitize_plain_text(&tree.description, 400),
                "subpath": "",
                "githubUrl": Value::Null,
                "localPath": path_str,
                "localPathShort": home_short(&path_str),
                "unpackedFromShort": Value::Null,
                "isFile": false,
                "isMcpb": false,
                "installName": tree.name,
                "valid": valid,
                "problem": if valid { Value::Null } else { json!("Invalid skill name.") },
                "summary": {
                    "script": false,
                    "tools": 0,
                    "views": 0,
                    "permissionsCount": 0,
                    "steps": 0,
                    "waits": 0,
                    "fileCount": tree.files.len(),
                    "bytes": total_bytes,
                },
            }));
        }
        let server_json = path.join("server.json");
        if let Some(raw) = read_checked_json(&server_json, MAX_LOCAL_SERVER_JSON_BYTES)?
            && extract_paste_text_from_server_json(&raw).is_some()
        {
            let sj_str = server_json.to_string_lossy().into_owned();
            let name = raw
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| path.file_name().and_then(|s| s.to_str()))
                .unwrap_or("server");
            let handle = random_hex_handle("additem")?;
            staged_batch.push((
                handle.clone(),
                StagedAddItem {
                    kind: "mcp-server",
                    name: sanitize_plain_text(name, 120),
                    slug: None,
                    local_path: server_json,
                    workflow_text: None,
                },
            ));
            items.push(json!({
                "handle": handle,
                "key": format!("mcp-server:{name}"),
                "kind": "mcp-server",
                "name": sanitize_plain_text(name, 120),
                "slug": Value::Null,
                "version": raw.get("version").and_then(Value::as_str),
                "description": sanitize_plain_text(raw.get("description").and_then(Value::as_str).unwrap_or(""), 400),
                "subpath": "server.json",
                "githubUrl": Value::Null,
                "localPath": sj_str,
                "localPathShort": home_short(&sj_str),
                "unpackedFromShort": Value::Null,
                "isFile": true,
                "isMcpb": false,
                "installName": Value::Null,
                "valid": true,
                "problem": Value::Null,
                "summary": {
                    "script": false,
                    "tools": 0,
                    "views": 0,
                    "permissionsCount": 0,
                    "steps": 0,
                    "waits": 0,
                    "fileCount": 1,
                    "bytes": Value::Null,
                },
            }));
        }
    }

    if !staged_batch.is_empty() {
        let mut guard = staged_add_items().lock().map_err(|_| "request_failed")?;
        if guard.len() + staged_batch.len() > MAX_STAGED_ADD_ITEMS {
            guard.clear();
        }
        for (h, item) in staged_batch {
            guard.insert(h, item);
        }
    }

    Ok(json!({
        "action": "add.inspectLocal",
        "sourceKind": "local",
        "sourceLabel": home_short(&path_str),
        "canonicalUrl": Value::Null,
        "ref": Value::Null,
        "commit": Value::Null,
        "items": items,
    }))
}
