//! Local offline reads, authorization, and safe edits for `servers.*`,
//! `editBuiltin`, `avatars.*`, `add.*`, `nativeext.*`, and validation guards
//! for host-delegated namespaces (`computers.*`, `publish.*`, `images.*`).
//!
//! Mirrors `native/desktop/preview/live-builtin-edits.ts`, `live-market-servers.ts`,
//! `live-market-add.ts`, and `live-market-nativeext.ts`.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::is_agent_id;

use super::builtin::{BuiltinFeatureFlags, apply_builtin_mcp_edit, profile_account_signed_in};
use super::catalog::handle_servers_detail;
use super::skills::apply_set_builtin_skill_enabled;
use super::storage::{
    MarketSettings, NEEDS_HOST, current_epoch_ms, has_active_mcp_terminal_takeover,
    load_avatar_packs, market_keys_file_exists, mcp_terminal_app_label, mcp_tools_has_server,
    prepare_settings_for_write, query_mcp_calls, write_settings_json,
};
use super::text::{
    DYNAMIC_ISLAND_PLUGIN_ID, MAX_PATH_CHARS, MAX_SERVERS_QUERY_CHARS, MAX_URL_CHARS,
    REMOTE_DESKTOP_PLUGIN_ID, has_forbidden_chars, is_hex_prefixed_handle, is_kettu_builtin_group,
    is_real_agent, is_safe_mcp_id, is_valid_listing_id, is_valid_native_plugin_id,
    is_valid_skill_name, safe_folder_label, safe_token_label, sanitize_plain_text,
    strict_tool_name,
};

const MAX_CALLS: usize = 120;
const MCP_RUN_IDLE_MIN: u64 = 1;
const MCP_RUN_IDLE_MAX: u64 = 24 * 60;
const MCP_RUN_START_MIN: u64 = 5;
const MCP_RUN_START_MAX: u64 = 600;
const MAX_IMPORT_HANDLES: usize = 256;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
const WEEK_MS: i64 = 7 * DAY_MS;
const MONTH_MS: i64 = 30 * DAY_MS;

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
            let mcp_obj = mcp.as_object_mut().ok_or(NEEDS_HOST)?;
            let kettu = mcp_obj
                .entry("kettu".to_owned())
                .or_insert_with(|| json!({ "off": [] }));
            let kettu_obj = kettu.as_object_mut().ok_or(NEEDS_HOST)?;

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
            // If encrypted keys/OAuth store exists, tool-change history exists for
            // this server, or any terminal takeover is active, delegate to Node
            // BEFORE mutating so keys, tool snapshots, and terminal bridges stay clean.
            if market_keys_file_exists(profile)?
                || mcp_tools_has_server(profile, server_id)?
                || has_active_mcp_terminal_takeover(profile)?
            {
                return Err(NEEDS_HOST);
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            if !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            Err(NEEDS_HOST)
        }
        "servers.setOn" => {
            exact_keys(data, &["action", "serverId", "on"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if !data.get("on").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            Err(NEEDS_HOST)
        }
        "servers.setAgents" => {
            exact_keys(data, &["action", "serverId", "agents"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            validate_server_agents_choice(data.get("agents"))?;
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            Err(NEEDS_HOST)
        }
        "servers.setToolOff" => {
            exact_keys(data, &["action", "serverId", "toolName", "off"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            let tool = data
                .get("toolName")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if strict_tool_name(tool).is_none() || !data.get("off").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            Err(NEEDS_HOST)
        }
        "servers.setRun" => {
            exact_keys(
                data,
                &["action", "serverId", "mode", "idleMinutes", "startSeconds"],
            )?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if let Some(mode) = data.get("mode")
                && !matches!(mode.as_str(), Some("session" | "folder" | "all" | "agent"))
            {
                return Err("invalid_request");
            }
            if let Some(idle) = data.get("idleMinutes") {
                let n = idle.as_u64().ok_or("invalid_request")?;
                if !(MCP_RUN_IDLE_MIN..=MCP_RUN_IDLE_MAX).contains(&n) {
                    return Err("invalid_request");
                }
            }
            if let Some(start) = data.get("startSeconds") {
                let n = start.as_u64().ok_or("invalid_request")?;
                if !(MCP_RUN_START_MIN..=MCP_RUN_START_MAX).contains(&n) {
                    return Err("invalid_request");
                }
            }
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            Err(NEEDS_HOST)
        }
        "servers.setTerminal" => {
            exact_keys(data, &["action", "serverId", "terminal"])?;
            let server_id = validate_server_id_arg(data.get("serverId"))?;
            if !data.get("terminal").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            if !settings.mcp_server_ids.contains_key(server_id) {
                return Err("not_found");
            }
            Err(NEEDS_HOST)
        }
        "servers.setProjects" => {
            exact_keys(data, &["action", "serverId", "mode", "projectHandles"])?;
            validate_server_id_arg(data.get("serverId"))?;
            let mode = data
                .get("mode")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !matches!(mode, "all" | "only" | "except") {
                return Err("invalid_request");
            }
            if mode != "all" {
                let handles = data
                    .get("projectHandles")
                    .and_then(Value::as_array)
                    .ok_or("invalid_request")?;
                if handles.len() > 200 {
                    return Err("invalid_request");
                }
                for h in handles {
                    let s = h.as_str().ok_or("invalid_request")?;
                    if !is_hex_prefixed_handle(s, "srvproj_") {
                        return Err("invalid_request");
                    }
                }
            }
            Err(NEEDS_HOST)
        }
        "servers.setKeys" => {
            exact_keys(data, &["action", "serverId", "values"])?;
            validate_server_id_arg(data.get("serverId"))?;
            let count = validate_input_values(data.get("values"), true)?;
            if count == 0 {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
        }
        "servers.acceptTools" => {
            exact_keys(data, &["action", "serverId", "handle", "names", "confirm"])?;
            validate_server_id_arg(data.get("serverId"))?;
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
                || !names
                    .iter()
                    .all(|n| n.as_str().and_then(strict_tool_name).is_some())
            {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
        }
        "servers.oauthDisconnect" => {
            exact_keys(data, &["action", "serverId", "confirm"])?;
            validate_server_id_arg(data.get("serverId"))?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
        }
        "servers.stop" => {
            exact_keys(data, &["action", "serverId", "instanceHandle"])?;
            validate_server_id_arg(data.get("serverId"))?;
            let handle = data
                .get("instanceHandle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "srvinst_") {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "servers.terminalList" => {
            exact_keys(data, &["action"])?;
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "servers.terminalPlan"
        | "servers.terminalOffPlan"
        | "servers.terminalDrift"
        | "servers.terminalBackups" => {
            exact_keys(data, &["action", "target"])?;
            let target = data
                .get("target")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_terminal_target(target) {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "servers.checkUpdate"
        | "servers.check"
        | "servers.reconnect"
        | "servers.oauthConnect"
        | "servers.oauthReopen"
        | "servers.oauthCancel"
        | "servers.logs" => {
            exact_keys(data, &["action", "serverId"])?;
            validate_server_id_arg(data.get("serverId"))?;
            Err(NEEDS_HOST)
        }
        "servers.detectSignIn" | "servers.bundlePrepare" | "servers.setEndpoint" => Err(NEEDS_HOST),
        _ => Err("unsupported_op"),
    }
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
        "avatars.installFolder" | "add.inspectLocal" => {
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "add.installWorkflow" | "add.prepareLocalMcp" => {
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_hex_prefixed_handle(handle, "additem_") {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
        }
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
            Err(NEEDS_HOST)
        }
        "add.releaseLocal" | "add.importAgentsScan" => Err(NEEDS_HOST),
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
            Err(NEEDS_HOST)
        }
        "nativeext.detail" | "nativeext.restart" | "nativeext.rollback" => {
            exact_keys(data, &["action", "pluginId"])?;
            parse_native_plugin_id(data.get("pluginId"))?;
            Err(NEEDS_HOST)
        }
        "nativeext.install" => {
            exact_keys(data, &["action", "pluginId", "confirmed", "acceptRecall"])?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            parse_optional_recall_id(data.get("acceptRecall"))?;
            parse_native_plugin_id(data.get("pluginId"))?;
            Err(NEEDS_HOST)
        }
        "nativeext.setEnabled" => {
            exact_keys(data, &["action", "pluginId", "enabled", "acceptRecall"])?;
            if !data.get("enabled").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            parse_optional_recall_id(data.get("acceptRecall"))?;
            parse_native_plugin_id(data.get("pluginId"))?;
            Err(NEEDS_HOST)
        }
        "nativeext.checkUpdates" => {
            exact_keys(data, &["action", "pluginId"])?;
            if let Some(pid) = data.get("pluginId") {
                parse_native_plugin_id(Some(pid))?;
            }
            Err(NEEDS_HOST)
        }
        "nativeext.update" => {
            exact_keys(data, &["action", "pluginId", "forceDisconnect"])?;
            if let Some(v) = data.get("forceDisconnect")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            parse_native_plugin_id(data.get("pluginId"))?;
            Err(NEEDS_HOST)
        }
        "nativeext.deferUpdate" => {
            exact_keys(data, &["action", "pluginId", "defer"])?;
            if !data.get("defer").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            parse_native_plugin_id(data.get("pluginId"))?;
            Err(NEEDS_HOST)
        }
        "nativeext.uninstall" => {
            exact_keys(data, &["action", "pluginId", "confirmed"])?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            parse_native_plugin_id(data.get("pluginId"))?;
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "nativeext.probePermissions" => {
            exact_keys(data, &["action", "pluginId"])?;
            let pid = parse_native_plugin_id(data.get("pluginId"))?;
            if pid != REMOTE_DESKTOP_PLUGIN_ID {
                return Err("operation_restricted");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
