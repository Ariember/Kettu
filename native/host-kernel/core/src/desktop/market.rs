//! Local desktop `market` (Marketplace) service entrypoint.
//!
//! Handles native Marketplace `overview`, cached local `discover`, built-in
//! Skills / built-in Kettu MCP / supported MCP server details, `builtinAgents`,
//! `skills.state` / `skills.detail` / `skills.detailChunk` / `skills.listTerminal`,
//! `servers.detail` / `servers.calls`, installed avatar-pack listing, strict
//! request validation & authorization, and safe atomic `settings.json` edits
//! directly on the broker host thread without starting Node.js.
//!
//! Preserves all persisted schemas (`settings.json`, `state/market-catalog.json`,
//! `state/market-skills.json`, `state/skill-usage.json`,
//! `state/market-skill-rollbacks.json`, `state/skill-terminal.json`,
//! `state/mcp-tools.json`, `state/mcp-terminal.json`, `state/mcp-calls/*.jsonl`,
//! `state/workflows.json`, `workflows/`, `marketplace/skills/`,
//! `marketplace/kettu-skills/`, `market-keys.json`, and `avatar-packs/`).
//! Returns precise domain errors for invalid, restricted, missing, conflicted,
//! or unavailable requests without any legacy host-fallback sentinels.

mod builtin;
mod switches;
pub use switches::switch_servers;
mod turn_skills;
pub use turn_skills::{agent_skill, required_skills};
mod catalog;
pub(super) mod instances;
pub mod oauth;

pub fn is_mcp_check(action: &str) -> bool {
    matches!(
        action,
        "checkMcpServer" | "reconnectSessionMcp" | "servers.check" | "servers.reconnect"
    )
}

/// Called only by a bounded broker worker. The caller resolves a session
/// link from the active row, never from a client-provided session id.
pub fn check_mcp(
    profile: &Path,
    data: &Value,
    link: Option<super::runtime::mcp::router::Link>,
) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or("invalid_request")?;
    exact_keys(body, &["action", "serverId"])?;
    let action = data["action"]
        .as_str()
        .filter(|s| is_mcp_check(s))
        .ok_or("invalid_request")?;
    let id = data["serverId"]
        .as_str()
        .filter(|s| is_safe_mcp_id(s))
        .ok_or("invalid_request")?;
    let current = || {
        let settings = load_effective_settings(profile, &json!({}))?;
        if settings.hosting_enabled
            || settings
                .mcp_server_ids
                .get(id)
                .is_some_and(|s| s == "plugin")
        {
            return Err("operation_restricted");
        }
        if !settings.mcp_server_ids.contains_key(id) {
            return Err("not_found");
        }
        Ok(settings)
    };
    let original = current()?;
    let reconnect = matches!(action, "reconnectSessionMcp" | "servers.reconnect");
    let result = if let Some(link) = link.filter(|_| reconnect) {
        link.reconnect(profile, id)
    } else {
        if action == "reconnectSessionMcp" {
            return Err("not_found");
        }
        if reconnect {
            for instance in instances::list(profile, id) {
                let handle = instance["handle"].as_str().ok_or("request_failed")?;
                instances::stop(profile, id, handle)?;
            }
        }
        super::runtime::mcp::router::probe(profile, id)
    };
    let settings = current()?;
    if settings.raw_obj.get("marketplace") != original.raw_obj.get("marketplace") {
        return Err("conflict");
    }
    let mut reply = if action.starts_with("servers.") {
        catalog::handle_servers_detail(profile, &settings, id, false)?
    } else {
        let status =
            project_single_mcp_server_status(profile, &settings, id)?.ok_or("not_found")?;
        json!({"action":action, "serverId":id, "status":status})
    };
    match result {
        Ok(count) => {
            reply["status"]["checkState"] = json!("connected");
            reply["status"]["toolsCount"] = json!(count);
            if action == "reconnectSessionMcp" {
                reply["sessionState"] = json!({"runState":"running","instances":1,"tools":count,"off":false,"routed":true,"project":false});
            }
        }
        Err("project_only") => reply["status"]["checkState"] = json!("project-only"),
        Err("mcp_credentials_required")
            if settings
                .mcp_servers
                .iter()
                .any(|s| s.id == id && s.spec.has_oauth()) =>
        {
            reply["status"]["checkState"] = json!("needs-sign-in");
        }
        Err(reason) => {
            reply["status"]["checkState"] = json!("error");
            reply["status"]["checkReason"] = json!(reason);
        }
    }
    Ok(reply)
}

/// Tool exposure uses the same effective settings as the Marketplace, including
/// per-agent switches, feature flags, disabled groups and locked protocol tools.
pub fn native_tools(
    profile: &Path,
    raw: &Value,
    agent: &str,
) -> Result<Option<Vec<Value>>, &'static str> {
    let settings = load_effective_settings(profile, raw)?;
    if settings.kettu_off_agents.iter().any(|off| off == agent)
        || settings
            .raw_obj
            .get("desktopPreferences")
            .and_then(|p| p.pointer("/builtin/off"))
            .and_then(Value::as_array)
            .is_some_and(|off| off.iter().any(|id| id == agent))
    {
        return Ok(None);
    }
    let mut flags = BuiltinFeatureFlags::from_profile(
        profile,
        &settings,
        profile_account_signed_in(profile, &settings),
    )?;
    if flags.ssh {
        flags.ssh = crate::desktop::ssh::inventory::enabled(profile)?;
    }
    let mut catalog = build_builtin_mcp(&settings, &flags, None);
    let tools = catalog["tools"].as_array_mut().ok_or("request_failed")?;
    tools.retain(|tool| {
        tool["off"] == false
            && (tool["asks"] == false
                || matches!(
                    tool["name"].as_str(),
                    Some(
                        "change_settings"
                            | "switch_extension"
                            | "switch_mcp_servers"
                            | "browser_upload_file"
                            | "create_routine"
                            | "update_routine"
                            | "delete_routine"
                            | "run_routine"
                    )
                ))
    });
    Ok(Some(std::mem::take(tools)))
}

/// Only whitelisted catalog fields cross the tool boundary. A command, URL,
/// header or environment value can carry credentials even in a manual entry.
pub fn native_servers(
    profile: &Path,
    raw: &Value,
    wanted: Option<&str>,
) -> Result<Value, &'static str> {
    use storage::{McpServerSpec, SkillAgents};
    let settings = load_effective_settings(profile, raw)?;
    let status = project_mcp_server_statuses(profile, &settings)?;
    let mut servers = Vec::new();
    let by_id = wanted.is_some_and(|id| status.iter().any(|s| s["serverId"] == id));
    for row in status {
        if let Some(key) = wanted
            && (if by_id {
                row["serverId"] != key
            } else {
                row["name"] != key
            })
        {
            continue;
        }
        let server = settings
            .mcp_servers
            .iter()
            .find(|s| row["serverId"] == s.id)
            .ok_or("request_failed")?;
        let agents = match &server.agents {
            SkillAgents::All => json!("all"),
            SkillAgents::List(ids) => json!(ids),
        };
        let (kind, variables) = match &server.spec {
            McpServerSpec::Http { headers, .. } => ("http", headers),
            McpServerSpec::Stdio { env, .. } => ("stdio", env),
        };
        let mut entry = json!({"id":row["serverId"],"name":row["name"],"title":row["title"],
            "on":server.on,"agents":agents,"projectsMode":server.projects_mode,
            "type":kind,"state":row["runState"],"tools":row["toolsCount"],
            "activeTools":row["activeToolsCount"],"toolsOff":server.tools_off.len(),
            "pendingToolChanges":row["pendingToolChanges"]});
        if wanted.is_some() {
            let detail = handle_top_mcp_detail(profile, &settings, &server.id)?;
            let names: Vec<_> = variables.iter().map(|var| &var.name).collect();
            entry["variables"] = json!(names);
            entry["toolList"] = detail["detail"]["tools"].clone();
        }
        servers.push(entry);
    }
    match (wanted, servers.len()) {
        (None, _) => Ok(json!({"servers":servers})),
        (Some(_), 0) => Err("not_found"),
        (Some(_), 1) => Ok(json!({"server":servers.remove(0)})),
        _ => Err("conflict"),
    }
}

pub fn native_skill(
    profile: &Path,
    raw: &Value,
    name: Option<&str>,
) -> Result<Value, &'static str> {
    let settings = load_effective_settings(profile, raw)?;
    let flags = BuiltinFeatureFlags::from_profile(
        profile,
        &settings,
        profile_account_signed_in(profile, &settings),
    )?;
    if let Some(name) = name {
        let skill = builtin::resolve_builtin_skill(profile, &settings, &flags, name)?
            .filter(|s| s.wire["enabled"] == true)
            .ok_or("not_found")?;
        return Ok(
            json!({"name":name,"text":skill.tree.skill_md,"truncated":skill.tree.truncated}),
        );
    }
    let skills: Vec<_> = builtin_skills_wire(&settings, &flags)
        .into_iter()
        .filter(|s| s["enabled"] == true)
        .collect();
    Ok(json!({"skills":skills}))
}

mod servers;
mod skills;
mod storage;
pub(crate) use storage::mcp_header_input;
pub(super) mod text;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

pub use self::builtin::MarketListenerStatus;
use self::builtin::{
    BuiltinFeatureFlags, build_builtin_mcp, builtin_skills_wire, handle_builtin_agents,
    profile_account_signed_in,
};
use self::catalog::{
    accept_staged_mcp_tools, handle_top_mcp_detail, load_mcp_catalog_cache,
    load_profile_workflow_cards, load_skills_catalog_overview, project_mcp_server_statuses,
    project_single_mcp_server_status, search_local_mcp_catalog,
};
use self::servers::{
    exact_keys, guard_nativeext_action, handle_add_or_avatars_action, handle_edit_builtin,
    handle_servers_action, split_shell_words,
};
use self::skills::{
    handle_skills_action, handle_top_builtin_skill_detail, handle_top_skill_detail,
};
use self::storage::{
    MarketSettings, clear_market_oauth_for_server, current_epoch_ms, dismiss_mcp_discovery_notice,
    load_effective_settings, load_market_keys_summary, load_mcp_discovery_notice,
    market_keys_file_exists, prepare_settings_for_write, random_hex_handle,
    remove_market_keys_for_server, remove_mcp_tools_server, write_settings_json,
};
use self::text::{
    MAX_ABOUT_CHARS, MAX_ID_CHARS, MAX_MCP_PASTE_CHARS, MAX_QUERY_CHARS, has_forbidden_chars,
    has_unsafe_paste_chars, is_desktop_market_kind, is_hex_prefixed_handle, is_marketplace_address,
    is_safe_mcp_id, is_safe_mcp_notice_id, is_valid_category_param, is_valid_directory_cursor,
    is_valid_handle, is_valid_listing_id, is_valid_skill_name, sanitize_plain_text,
    scrub_url_credentials, strict_tool_name,
};

const MCP_IMPORT_TTL_MS: i64 = 5 * 60_000;
const MAX_STAGED_IMPORTS: usize = 128;

#[derive(Clone, Debug)]
enum StagedImportKind {
    Preview {
        name: String,
        spec: Value,
        transport: &'static str,
        target: String,
        blocked: bool,
    },
    Manage {
        server_id: String,
        name: String,
        transport: &'static str,
        target: String,
    },
}

#[derive(Clone, Debug)]
struct StagedMcpImport {
    profile: PathBuf,
    created_at: i64,
    kind: StagedImportKind,
}

fn staged_mcp_imports() -> &'static Mutex<HashMap<String, StagedMcpImport>> {
    static IMPORTS: OnceLock<Mutex<HashMap<String, StagedMcpImport>>> = OnceLock::new();
    IMPORTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Dispatches a local desktop `"market"` service request.
///
/// Accepts the locked profile directory (`profile`), raw `settings.json` JSON (`raw`),
/// and the untrusted request payload (`data`). Returns the exact wire `data` reply
/// matching `native/desktop/preview/live-market.ts`, or a safe static error code
/// (`"invalid_request"`, `"unexpected_field"`, `"unsupported_op"`, `"not_found"`,
/// `"conflict"`, `"operation_restricted"`, `"empty_text"`, `"text_too_long"`,
/// `"request_failed"`).
pub fn service(profile: &Path, raw: &Value, data: &Value) -> Result<Value, &'static str> {
    service_with_raw(profile, raw, data).map(|(reply, _)| reply)
}

/// Variant of [`service`] that also returns `Some(next_raw)` whenever a safe local
/// edit persisted an updated `<profile>/settings.json`, allowing callers holding an
/// in-memory `raw` settings cache to stay synchronized without re-reading disk.
pub fn service_with_raw(
    profile: &Path,
    raw: &Value,
    data: &Value,
) -> Result<(Value, Option<Value>), &'static str> {
    service_with_context(profile, raw, data, || None)
}

/// Variant of [`service_with_raw`] accepting a live listener status callback.
///
/// The broker passes real runtime listener state via `listener_status` so
/// `overview` and `detail(kind="builtin-kettu")` report true listener state
/// without fabricating `running` or external listener status.
pub fn service_with_context<F>(
    profile: &Path,
    raw: &Value,
    data: &Value,
    listener_status: F,
) -> Result<(Value, Option<Value>), &'static str>
where
    F: FnOnce() -> Option<MarketListenerStatus>,
{
    let body = data.as_object().ok_or("invalid_request")?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    if action == "editBuiltin" {
        let settings = load_effective_settings(profile, raw)?;
        return handle_edit_builtin(profile, &settings, body);
    }

    if let Some((namespace, _)) = action.split_once('.')
        && !namespace.is_empty()
    {
        match namespace {
            "skills" => {
                let settings = load_effective_settings(profile, raw)?;
                return handle_skills_action(profile, &settings, action, body);
            }
            "servers" => {
                let settings = load_effective_settings(profile, raw)?;
                return handle_servers_action(profile, &settings, action, body);
            }
            "add" | "avatars" => {
                let settings = load_effective_settings(profile, raw)?;
                return handle_add_or_avatars_action(profile, &settings, action, body);
            }
            "nativeext" => {
                return guard_nativeext_action(action, body);
            }
            "computers" | "publish" | "images" => {
                return Err("unsupported_op");
            }
            _ => return Err("unsupported_op"),
        }
    }

    handle_top_level(profile, raw, action, body, listener_status)
}

fn handle_top_level<F>(
    profile: &Path,
    raw: &Value,
    action: &str,
    data: &Map<String, Value>,
    listener_status: F,
) -> Result<(Value, Option<Value>), &'static str>
where
    F: FnOnce() -> Option<MarketListenerStatus>,
{
    match action {
        "overview" => {
            exact_keys(data, &["action", "refresh"])?;
            if let Some(v) = data.get("refresh")
                && !v.is_boolean()
            {
                return Err("invalid_request");
            }
            Ok((handle_overview(profile, raw, listener_status)?, None))
        }
        "discover" => {
            exact_keys(data, &["action", "source", "mode"])?;
            let source = match data.get("source") {
                None => "all",
                Some(v) => match v.as_str() {
                    Some(s @ ("all" | "catalog" | "skills" | "community")) => s,
                    _ => return Err("invalid_request"),
                },
            };
            let mode = match data.get("mode") {
                None => "cached",
                Some(v) => match v.as_str() {
                    Some(m @ ("cached" | "refresh")) => m,
                    _ => return Err("invalid_request"),
                },
            };
            Ok((handle_discover(profile, raw, source, mode)?, None))
        }
        "search" => {
            exact_keys(data, &["action", "query", "kind"])?;
            let q = data
                .get("query")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let trimmed = q.trim();
            if trimmed.is_empty() || trimmed.len() > MAX_QUERY_CHARS || has_forbidden_chars(trimmed)
            {
                return Err("invalid_request");
            }
            let kind = match data.get("kind") {
                None => "all",
                Some(k) => match k.as_str() {
                    Some(v @ ("all" | "skills" | "mcp" | "workflows")) => v,
                    _ => return Err("invalid_request"),
                },
            };
            let settings = load_effective_settings(profile, raw)?;
            let now_ms = current_epoch_ms();
            let mcp_items = if kind == "all" || kind == "mcp" {
                search_local_mcp_catalog(profile, trimmed, now_ms)?
            } else {
                Vec::new()
            };
            let needle = trimmed.to_ascii_lowercase();
            let community_items: Vec<Value> =
                if settings.cloud_enabled && matches!(kind, "all" | "workflows") {
                    load_profile_workflow_cards(profile, &settings)?
                        .into_iter()
                        .filter(|card| {
                            let hay = format!(
                                "{} {} {}",
                                card["name"].as_str().unwrap_or(""),
                                card["description"].as_str().unwrap_or(""),
                                card["slug"].as_str().unwrap_or("")
                            )
                            .to_ascii_lowercase();
                            hay.contains(&needle)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            Ok((
                json!({
                    "action": "search",
                    "query": trimmed,
                    "kind": kind,
                    "mcp": {
                        "items": mcp_items,
                        "hasError": false,
                    },
                    "community": {
                        "items": community_items,
                        "hasError": false,
                    },
                }),
                None,
            ))
        }
        "communityPage" => {
            validate_directory_scope(data)?;
            let settings = load_effective_settings(profile, raw)?;
            if !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "translateListing" => {
            if data.len() != 2 {
                return Err("invalid_request");
            }
            let text = data
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if text.trim().is_empty() || text.chars().count() > MAX_ABOUT_CHARS {
                return Err("invalid_request");
            }
            Err("request_failed")
        }
        "detail" => {
            exact_keys(data, &["action", "kind", "id"])?;
            let kind = data
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !matches!(
                kind,
                "mcp" | "skill" | "builtin-skill" | "community" | "builtin-kettu"
            ) {
                return Err("invalid_request");
            }
            let id = data
                .get("id")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if id.is_empty() || id.len() > MAX_ID_CHARS || has_forbidden_chars(id) {
                return Err("invalid_request");
            }
            let reply = match kind {
                "builtin-kettu" => {
                    if id != "kettu" {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    let signed_in = profile_account_signed_in(profile, &settings);
                    let flags = BuiltinFeatureFlags::from_profile(profile, &settings, signed_in)?;
                    let live = listener_status();
                    let builtin = build_builtin_mcp(&settings, &flags, live.as_ref());
                    json!({
                        "action": "detail",
                        "kind": "builtin-kettu",
                        "id": "kettu",
                        "missing": false,
                        "detail": {
                            "kind": "builtin-kettu",
                            "builtin": builtin,
                        },
                    })
                }
                "community" => {
                    if !is_valid_listing_id(id) {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    if !settings.cloud_enabled {
                        return Err("operation_restricted");
                    }
                    return Err("request_failed");
                }
                "builtin-skill" => {
                    if !is_valid_skill_name(id) {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    handle_top_builtin_skill_detail(profile, &settings, id)?
                }
                "mcp" => {
                    if !is_safe_mcp_id(id) {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    handle_top_mcp_detail(profile, &settings, id)?
                }
                "skill" => {
                    if id.contains("..") || id.contains('\\') || id.chars().any(char::is_whitespace)
                    {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    handle_top_skill_detail(profile, &settings, id)?
                }
                _ => return Err("invalid_request"),
            };
            Ok((reply, None))
        }
        "sharedListing" => {
            exact_keys(data, &["action", "address"])?;
            let addr = data
                .get("address")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_marketplace_address(addr) {
                return Err("invalid_request");
            }
            let settings = load_effective_settings(profile, raw)?;
            if !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            Err("request_failed")
        }
        "acceptMcpTools" => {
            exact_keys(data, &["action", "serverId", "handle", "names", "confirm"])?;
            let server_id = data
                .get("serverId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let names = data
                .get("names")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_safe_mcp_id(server_id)
                || !is_hex_prefixed_handle(handle, "mcpdiff_")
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
            let settings = load_effective_settings(profile, raw)?;
            accept_staged_mcp_tools(profile, &settings, server_id, handle, &parsed_names)?;
            let status = project_single_mcp_server_status(profile, &settings, server_id)?
                .ok_or("not_found")?;
            Ok((
                json!({
                    "action": "acceptMcpTools",
                    "serverId": server_id,
                    "status": status,
                }),
                None,
            ))
        }
        "disconnectMcpOAuth" => {
            exact_keys(data, &["action", "serverId", "confirm"])?;
            let server_id = data
                .get("serverId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if data.get("confirm").and_then(Value::as_bool) != Some(true)
                || !is_safe_mcp_id(server_id)
            {
                return Err("invalid_request");
            }
            let settings = load_effective_settings(profile, raw)?;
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
            let status = project_single_mcp_server_status(profile, &settings, server_id)?
                .ok_or("not_found")?;
            Ok((
                json!({
                    "action": "disconnectMcpOAuth",
                    "serverId": server_id,
                    "status": status,
                    "oauth": Value::Null,
                }),
                None,
            ))
        }
        "builtinAgents" => {
            exact_keys(data, &["action"])?;
            let settings = load_effective_settings(profile, raw)?;
            Ok((handle_builtin_agents(profile, &settings)?, None))
        }
        "mcpDiscoveryNotice" => {
            exact_keys(data, &["action"])?;
            let _ = load_effective_settings(profile, raw)?;
            Ok((load_mcp_discovery_notice(profile)?, None))
        }
        "dismissMcpNotice" => {
            let id = data
                .get("id")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_safe_mcp_notice_id(id) {
                return Err("invalid_request");
            }
            exact_keys(data, &["action", "id"])?;
            let settings = load_effective_settings(profile, raw)?;
            if settings.hosting_enabled {
                return Err("operation_restricted");
            }
            dismiss_mcp_discovery_notice(profile, id)?;
            Ok((
                json!({
                    "action": "dismissMcpNotice",
                    "id": id,
                    "dismissed": true,
                }),
                None,
            ))
        }
        "externalMcpStatus" => {
            exact_keys(data, &["action"])?;
            let settings = load_effective_settings(profile, raw)?;
            let live = listener_status();
            Ok((
                build_external_mcp_status_reply(
                    "externalMcpStatus",
                    profile,
                    &settings,
                    live.as_ref(),
                )?,
                None,
            ))
        }
        "updateCliAgents" => {
            exact_keys(data, &["action", "enabled"])?;
            let enabled = data
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let settings = load_effective_settings(profile, raw)?;
            let mut next_raw = prepare_settings_for_write(profile, &settings)?;
            let cli = next_raw
                .entry("cli".to_owned())
                .or_insert_with(|| json!({ "agents": {} }));
            let cli_obj = cli.as_object_mut().ok_or("request_failed")?;
            let agents = cli_obj
                .entry("agents".to_owned())
                .or_insert_with(|| json!({}));
            let agents_obj = agents.as_object_mut().ok_or("request_failed")?;
            agents_obj.insert("enabled".to_owned(), Value::Bool(enabled));

            let next_val = Value::Object(next_raw);
            write_settings_json(profile, &next_val)?;
            let updated = load_effective_settings(profile, &next_val)?;
            let live = listener_status();
            let reply = build_external_mcp_status_reply(
                "updateCliAgents",
                profile,
                &updated,
                live.as_ref(),
            )?;
            Ok((reply, Some(next_val)))
        }
        "updateExternalMcp" => {
            exact_keys(data, &["action", "enabled", "httpEnabled", "port"])?;
            let has_enabled = data.contains_key("enabled");
            let has_http = data.contains_key("httpEnabled");
            let has_port = data.contains_key("port");
            if !has_enabled && !has_http && !has_port {
                return Err("invalid_request");
            }
            if has_enabled && !data["enabled"].is_boolean() {
                return Err("invalid_request");
            }
            if has_http && !data["httpEnabled"].is_boolean() {
                return Err("invalid_request");
            }
            if has_port {
                let port = data["port"].as_u64().ok_or("invalid_request")?;
                if port != 0 && !(1024..=65_535).contains(&port) {
                    return Err("invalid_request");
                }
            }
            let settings = load_effective_settings(profile, raw)?;
            let mut next_raw = prepare_settings_for_write(profile, &settings)?;
            let mcp = next_raw
                .entry("mcp".to_owned())
                .or_insert_with(|| json!({ "kettu": {} }));
            let mcp_obj = mcp.as_object_mut().ok_or("request_failed")?;
            let kettu = mcp_obj
                .entry("kettu".to_owned())
                .or_insert_with(|| json!({}));
            let kettu_obj = kettu.as_object_mut().ok_or("request_failed")?;
            let external = kettu_obj
                .entry("external".to_owned())
                .or_insert_with(|| json!({}));
            let ext_obj = external.as_object_mut().ok_or("request_failed")?;
            if let Some(enabled) = data.get("enabled").and_then(Value::as_bool) {
                ext_obj.insert("enabled".to_owned(), Value::Bool(enabled));
            }
            if let Some(http_enabled) = data.get("httpEnabled").and_then(Value::as_bool) {
                ext_obj.insert("httpEnabled".to_owned(), Value::Bool(http_enabled));
            }
            if let Some(port) = data.get("port").and_then(Value::as_u64) {
                ext_obj.insert("port".to_owned(), json!(port));
            }

            let next_val = Value::Object(next_raw);
            write_settings_json(profile, &next_val)?;
            let updated = load_effective_settings(profile, &next_val)?;
            let live = listener_status();
            let reply = build_external_mcp_status_reply(
                "updateExternalMcp",
                profile,
                &updated,
                live.as_ref(),
            )?;
            Ok((reply, Some(next_val)))
        }
        "rotateExternalToken" | "retryBuiltinMcp" => {
            exact_keys(data, &["action"])?;
            Err("listener_unavailable")
        }
        "manualMcp" => {
            exact_keys(data, &["action"])?;
            let settings = load_effective_settings(profile, raw)?;
            Ok((handle_manual_mcp(profile, &settings)?, None))
        }
        "discardMcp" => {
            exact_keys(data, &["action"])?;
            if let Ok(mut guard) = staged_mcp_imports().lock() {
                guard.retain(|_, v| v.profile != profile);
            }
            Ok((
                json!({
                    "action": "mcpImport",
                    "mode": "discarded",
                    "rows": [],
                    "errors": 0,
                }),
                None,
            ))
        }
        "previewMcp" => {
            exact_keys(data, &["action", "text"])?;
            let text = data
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if text.encode_utf16().count() > MAX_MCP_PASTE_CHARS {
                return Err("text_too_long");
            }
            if text.trim().is_empty() {
                return Err("empty_text");
            }
            if has_unsafe_paste_chars(text) {
                return Err("invalid_request");
            }
            let settings = load_effective_settings(profile, raw)?;
            Ok((handle_preview_mcp(profile, &settings, text)?, None))
        }
        "discoverMcp" => {
            exact_keys(data, &["action", "confirmed"])?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            Err("request_failed")
        }
        "addMcp" => {
            exact_keys(data, &["action", "handle", "confirmed"])?;
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true)
                || !is_hex_prefixed_handle(handle, "mcpimp_")
            {
                return Err("invalid_request");
            }
            let settings = load_effective_settings(profile, raw)?;
            handle_add_mcp(profile, &settings, handle)
        }
        "manageMcp" => {
            exact_keys(data, &["action", "handle", "operation", "confirmed"])?;
            let handle = data
                .get("handle")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let op = data
                .get("operation")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true)
                || !is_hex_prefixed_handle(handle, "mcpimp_")
                || !matches!(op, "enable" | "disable" | "remove")
            {
                return Err("invalid_request");
            }
            let settings = load_effective_settings(profile, raw)?;
            handle_manage_mcp(profile, &settings, handle, op)
        }
        _ => Err("unsupported_op"),
    }
}

fn handle_overview<F>(
    profile: &Path,
    raw: &Value,
    listener_status: F,
) -> Result<Value, &'static str>
where
    F: FnOnce() -> Option<MarketListenerStatus>,
{
    let settings = load_effective_settings(profile, raw)?;

    let now_ms = current_epoch_ms();
    let signed_in = profile_account_signed_in(profile, &settings);
    let flags = BuiltinFeatureFlags::from_profile(profile, &settings, signed_in)?;

    let mcp_catalog = load_mcp_catalog_cache(profile, now_ms)?;
    let skills_catalog = load_skills_catalog_overview(profile, now_ms)?;
    let builtin_skills = builtin_skills_wire(&settings, &flags);
    let workflow_cards = load_profile_workflow_cards(profile, &settings)?;
    let mcp_servers = project_mcp_server_statuses(profile, &settings)?;
    let live = listener_status();
    let builtin_mcp = build_builtin_mcp(&settings, &flags, live.as_ref());

    let remote_catalog = if mcp_catalog.is_fresh {
        "ready"
    } else {
        "idle"
    };
    let remote_skills = if skills_catalog.is_fresh {
        "ready"
    } else {
        "idle"
    };
    let remote_community = if settings.cloud_enabled {
        "idle"
    } else {
        "disabled"
    };

    Ok(json!({
        "action": "overview",
        "generatedAt": now_ms,
        "cloudEnabled": settings.cloud_enabled,
        "signedIn": settings.cloud_enabled && signed_in,
        "remote": {
            "catalog": remote_catalog,
            "skills": remote_skills,
            "community": remote_community,
        },
        "catalog": mcp_catalog.wire,
        "skills": {
            "catalog": skills_catalog.catalog,
            "repositories": skills_catalog.repositories,
            "builtin": builtin_skills,
            "own": [],
            "stale": skills_catalog.stale,
            "hasError": false,
        },
        "community": {
            "personalError": false,
            "next": Value::Null,
            "total": Value::Null,
            "featured": [],
            "featuredError": false,
            "signedIn": settings.cloud_enabled && signed_in,
            "items": workflow_cards,
            "yours": [],
            "hasMore": false,
            "hasError": false,
        },
        "mcp": {
            "builtin": builtin_mcp,
            "servers": mcp_servers,
            "hasError": false,
            "insightHasError": false,
        },
    }))
}

fn handle_discover(
    profile: &Path,
    raw: &Value,
    source: &str,
    mode: &str,
) -> Result<Value, &'static str> {
    let settings = load_effective_settings(profile, raw)?;
    let now_ms = current_epoch_ms();
    let mcp_catalog = load_mcp_catalog_cache(profile, now_ms)?;
    let skills_catalog = load_skills_catalog_overview(profile, now_ms)?;

    let remote_catalog = if mcp_catalog.is_fresh {
        "ready"
    } else {
        "idle"
    };
    let remote_skills = if skills_catalog.is_fresh {
        "ready"
    } else {
        "idle"
    };
    let remote_community = if settings.cloud_enabled {
        "idle"
    } else {
        "disabled"
    };

    if mode == "refresh" {
        if source == "community" && !settings.cloud_enabled {
            return Ok(json!({
                "action": "discover",
                "started": false,
                "remote": {
                    "catalog": remote_catalog,
                    "skills": remote_skills,
                    "community": "disabled",
                },
            }));
        }
        return Err("request_failed");
    }

    Ok(json!({
        "action": "discover",
        "started": false,
        "remote": {
            "catalog": remote_catalog,
            "skills": remote_skills,
            "community": remote_community,
        },
    }))
}

fn build_external_mcp_status_reply(
    action: &str,
    profile: &Path,
    settings: &MarketSettings,
    live: Option<&MarketListenerStatus>,
) -> Result<Value, &'static str> {
    let signed_in = profile_account_signed_in(profile, settings);
    let flags = BuiltinFeatureFlags::from_profile(profile, settings, signed_in)?;
    let builtin = build_builtin_mcp(settings, &flags, live);

    let ext_obj = settings
        .raw_obj
        .get("mcp")
        .and_then(|m| m.get("kettu"))
        .and_then(|k| k.get("external"))
        .or_else(|| {
            settings
                .raw_obj
                .get("desktopPreferences")?
                .pointer("/builtin/external")
        })
        .and_then(Value::as_object);
    let ext_enabled = ext_obj
        .and_then(|e| e.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(settings.external_mcp_enabled);
    let ext_http_enabled = ext_obj
        .and_then(|e| e.get("httpEnabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ext_port = ext_obj
        .and_then(|e| e.get("port"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let cli_enabled = settings
        .raw_obj
        .get("cli")
        .and_then(|c| c.get("agents"))
        .and_then(|a| a.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let tool_count = builtin["tools"].as_array().map_or(0, Vec::len);
    let external = json!({
        "enabled": live.map_or(ext_enabled, |l| l.external_enabled),
        "httpEnabled": live.is_some_and(|l| l.external_http_enabled),
        "configuredPort": ext_port,
        "httpUrl": live.and_then(|l| l.external_http_port).map(|p| format!("http://127.0.0.1:{p}/mcp")),
        "httpPort": live.and_then(|l| l.external_http_port),
        "httpToken": Value::Null,
        "httpTokenMasked": Value::Null,
        "httpError": live.and_then(|l| l.external_http_error.as_deref()),
        "bridgeCommand": Value::Null,
        "bridgeArgs": [],
        "toolCount": tool_count,
        "activeConnections": live.map_or(0, |l| l.external_active_connections),
    });

    Ok(json!({
        "action": action,
        "builtin": builtin,
        "external": external,
        "settings": {
            "enabled": ext_enabled,
            "httpEnabled": ext_http_enabled,
            "port": ext_port,
        },
        "canEdit": !settings.hosting_enabled,
        "cli": Value::Null,
        "cliSettings": { "enabled": cli_enabled },
        "canEditCli": !settings.hosting_enabled,
    }))
}

fn store_staged_imports(
    profile: &Path,
    items: Vec<(String, StagedImportKind)>,
) -> Result<(), &'static str> {
    let now = current_epoch_ms();
    let mut guard = staged_mcp_imports().lock().map_err(|_| "request_failed")?;
    guard.retain(|_, v| now.saturating_sub(v.created_at) < MCP_IMPORT_TTL_MS);
    while guard.len() + items.len() > MAX_STAGED_IMPORTS {
        if let Some(oldest) = guard
            .iter()
            .min_by_key(|(_, v)| v.created_at)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        } else {
            break;
        }
    }
    for (handle, kind) in items {
        guard.insert(
            handle,
            StagedMcpImport {
                profile: profile.to_path_buf(),
                created_at: now,
                kind,
            },
        );
    }
    Ok(())
}

fn handle_manual_mcp(profile: &Path, settings: &MarketSettings) -> Result<Value, &'static str> {
    let mut rows = Vec::new();
    let mut staged = Vec::new();
    for server in &settings.mcp_servers {
        if server.source != "manual" {
            continue;
        }
        let handle = random_hex_handle("mcpimp")?;
        let (transport, target) = match &server.spec {
            storage::McpServerSpec::Http { url, .. } => {
                (server.spec.wire_transport(), scrub_url_credentials(url))
            }
            storage::McpServerSpec::Stdio { command, args, .. } => {
                let mut cmd = command.clone();
                if !args.is_empty() {
                    cmd.push(' ');
                    cmd.push_str(&args.join(" "));
                }
                ("stdio", sanitize_plain_text(&cmd, 1_024))
            }
        };
        let secret_count = server.spec.inputs().iter().filter(|i| i.secret).count();
        rows.push(json!({
            "serverId": server.id,
            "handle": handle,
            "name": sanitize_plain_text(&server.name, 48),
            "transport": transport,
            "target": target,
            "on": server.on,
            "secretCount": secret_count,
        }));
        staged.push((
            handle,
            StagedImportKind::Manage {
                server_id: server.id.clone(),
                name: server.name.clone(),
                transport,
                target,
            },
        ));
    }
    store_staged_imports(profile, staged)?;
    Ok(json!({
        "action": "mcpImport",
        "mode": "discovered",
        "rows": rows,
        "errors": 0,
    }))
}

fn handle_preview_mcp(
    profile: &Path,
    settings: &MarketSettings,
    text: &str,
) -> Result<Value, &'static str> {
    let trimmed = text.trim();
    let existing_names: HashSet<String> = settings
        .mcp_servers
        .iter()
        .map(|s| s.name.trim().to_ascii_lowercase())
        .collect();

    let mut candidates: Vec<(String, Value, &'static str, String, bool)> = Vec::new();
    let mut errors = 0usize;

    if trimmed.starts_with('{') {
        let parsed: Value = serde_json::from_str(trimmed).map_err(|_| "invalid_request")?;
        let obj = parsed.as_object().ok_or("invalid_request")?;
        let map = obj
            .get("mcpServers")
            .and_then(Value::as_object)
            .unwrap_or(obj);
        for (raw_name, raw_entry) in map {
            let Some(entry) = raw_entry.as_object() else {
                errors += 1;
                continue;
            };
            let name = sanitize_plain_text(raw_name, 48);
            if name.is_empty() {
                errors += 1;
                continue;
            }
            if let Some(url) = entry.get("url").and_then(Value::as_str).map(str::trim)
                && (url.starts_with("https://") || url.starts_with("http://"))
            {
                let sse = entry.get("type").is_some_and(|v| v == "sse")
                    || entry.get("transport").is_some_and(|v| v == "sse");
                let transport = if sse { "sse" } else { "http" };
                let headers = super::runtime::mcp::import_http_headers(entry.get("headers"));
                let sensitive =
                    super::runtime::mcp::validate_safe_http_url(url).is_err() || headers.is_err();
                let target = scrub_url_credentials(url);
                let mut spec = json!({
                    "type": "http",
                    "transport": if sse { "sse" } else { "streamable-http" },
                    "url": url,
                    "headers": headers.ok(),
                });
                if let Some(flow) = entry
                    .get("oauth")
                    .and_then(|v| v.get("flow"))
                    .and_then(Value::as_str)
                {
                    if !matches!(flow, "browser" | "device") {
                        errors += 1;
                        continue;
                    }
                    spec["oauth"] = json!({"flow":flow});
                }
                candidates.push((name, spec, transport, target, sensitive));
            } else if let Some(command) =
                entry.get("command").and_then(Value::as_str).map(str::trim)
                && !command.is_empty()
            {
                let args: Vec<String> = entry
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut target_raw = command.to_owned();
                if !args.is_empty() {
                    target_raw.push(' ');
                    target_raw.push_str(&args.join(" "));
                }
                let target = sanitize_plain_text(&target_raw, 1_024);
                let spec = json!({
                    "type": "stdio",
                    "command": command,
                    "args": args,
                    "env": [],
                });
                candidates.push((name, spec, "stdio", target, false));
            } else {
                errors += 1;
            }
        }
    } else if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        let sensitive = super::runtime::mcp::validate_safe_http_url(trimmed).is_err();
        let target = scrub_url_credentials(trimmed);
        let host = target
            .strip_prefix("https://")
            .or_else(|| target.strip_prefix("http://"))
            .and_then(|s| s.split(['/', ':', '?']).next())
            .unwrap_or("server");
        let name = sanitize_plain_text(host, 48);
        let spec = json!({
            "type": "http",
            "transport": "streamable-http",
            "url": trimmed,
            "headers": [],
        });
        candidates.push((name, spec, "http", target, sensitive));
    } else if let Some(words) = split_shell_words(trimmed)
        && !words.is_empty()
    {
        let command = words[0].clone();
        let args = words[1..].to_vec();
        let name_src = args
            .iter()
            .rev()
            .find(|a| !a.starts_with('-'))
            .unwrap_or(&command);
        let name =
            sanitize_plain_text(name_src.rsplit('/').next().unwrap_or(name_src.as_str()), 48);
        let target = sanitize_plain_text(trimmed, 1_024);
        let spec = json!({
            "type": "stdio",
            "command": command,
            "args": args,
            "env": [],
        });
        candidates.push((name, spec, "stdio", target, false));
    } else {
        return Err("invalid_request");
    }

    if candidates.is_empty() {
        return Err("invalid_request");
    }

    let mut rows = Vec::new();
    let mut staged = Vec::new();
    for (name, spec, transport, target, sensitive) in candidates {
        let name = if matches!(transport, "http" | "sse") {
            name.to_ascii_lowercase()
                .replace(
                    |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'),
                    "-",
                )
                .trim_matches(['-', '_'])
                .to_owned()
        } else {
            name
        };
        if name.is_empty() || name == "kettu" {
            errors += 1;
            continue;
        }
        let handle = random_hex_handle("mcpimp")?;
        let blocked_reason = if sensitive {
            Some("sensitive")
        } else if existing_names.contains(&name.to_ascii_lowercase()) {
            Some("conflict")
        } else {
            None
        };
        let mut row = json!({
            "handle": handle,
            "name": name,
            "transport": transport,
            "target": target,
            "on": true,
            "secretCount": 0,
        });
        if let Some(reason) = blocked_reason {
            row["blocked"] = Value::String(reason.to_owned());
        }
        rows.push(row);
        staged.push((
            handle,
            StagedImportKind::Preview {
                name,
                spec,
                transport,
                target,
                blocked: blocked_reason.is_some(),
            },
        ));
    }
    store_staged_imports(profile, staged)?;
    Ok(json!({
        "action": "mcpImport",
        "mode": "preview",
        "rows": rows,
        "errors": errors,
    }))
}

fn handle_add_mcp(
    profile: &Path,
    settings: &MarketSettings,
    handle: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let staged = {
        let mut guard = staged_mcp_imports().lock().map_err(|_| "request_failed")?;
        guard.remove(handle)
    }
    .ok_or("not_found")?;

    let now = current_epoch_ms();
    if staged.profile != profile || now.saturating_sub(staged.created_at) >= MCP_IMPORT_TTL_MS {
        return Err("not_found");
    }
    let StagedImportKind::Preview {
        name,
        spec,
        transport,
        target,
        blocked,
    } = staged.kind
    else {
        return Err("invalid_request");
    };
    if blocked {
        return Err("conflict");
    }

    let mp = next_raw
        .entry("marketplace".to_owned())
        .or_insert_with(|| json!({ "mcp": [], "skills": [] }));
    let mp_obj = mp.as_object_mut().ok_or("request_failed")?;
    let mcp_arr = mp_obj
        .entry("mcp".to_owned())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("request_failed")?;
    if mcp_arr.iter().any(|s| {
        s.get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.eq_ignore_ascii_case(&name))
    }) {
        return Err("conflict");
    }

    let mut slug = String::new();
    for ch in name.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug_clean = slug.trim_matches('-');
    let server_id = format!(
        "manual:{}",
        if slug_clean.is_empty() {
            "server"
        } else {
            slug_clean
        }
    );
    if mcp_arr.iter().any(|s| s["id"] == server_id) {
        return Err("conflict");
    }
    mcp_arr.push(json!({
        "id": server_id,
        "name": name,
        "title": name,
        "source": "manual",
        "version": Value::Null,
        "spec": spec,
        "agents": "all",
        "on": true,
    }));

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    Ok((
        json!({
            "action": "mcpImport",
            "mode": "installed",
            "rows": [{
                "serverId": server_id,
                "handle": handle,
                "name": name,
                "transport": transport,
                "target": target,
                "on": true,
                "secretCount": 0,
            }],
            "errors": 0,
        }),
        Some(next_val),
    ))
}

fn handle_manage_mcp(
    profile: &Path,
    settings: &MarketSettings,
    handle: &str,
    op: &str,
) -> Result<(Value, Option<Value>), &'static str> {
    let mut next_raw = prepare_settings_for_write(profile, settings)?;
    let staged = {
        let mut guard = staged_mcp_imports().lock().map_err(|_| "request_failed")?;
        guard.remove(handle)
    }
    .ok_or("not_found")?;

    let now = current_epoch_ms();
    if staged.profile != profile || now.saturating_sub(staged.created_at) >= MCP_IMPORT_TTL_MS {
        return Err("not_found");
    }
    let StagedImportKind::Manage {
        server_id,
        name,
        transport,
        target,
    } = staged.kind
    else {
        return Err("invalid_request");
    };

    if op == "remove" && market_keys_file_exists(profile)? {
        let _ = load_market_keys_summary(profile)?;
    }

    let arr = next_raw
        .get_mut("marketplace")
        .and_then(Value::as_object_mut)
        .and_then(|mp| mp.get_mut("mcp"))
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;

    let mut next_on = false;
    match op {
        "enable" | "disable" => {
            let on = op == "enable";
            let entry = arr
                .iter_mut()
                .find_map(|e| {
                    let obj = e.as_object_mut()?;
                    (obj.get("id").and_then(Value::as_str) == Some(server_id.as_str()))
                        .then_some(obj)
                })
                .ok_or("not_found")?;
            entry.insert("on".to_owned(), Value::Bool(on));
            next_on = on;
        }
        "remove" => {
            let before = arr.len();
            arr.retain(|e| e.get("id").and_then(Value::as_str) != Some(server_id.as_str()));
            if arr.len() == before {
                return Err("not_found");
            }
        }
        _ => return Err("invalid_request"),
    }

    let next_val = Value::Object(next_raw);
    write_settings_json(profile, &next_val)?;
    if op == "remove" {
        let _ = remove_mcp_tools_server(profile, &server_id);
        let _ = remove_market_keys_for_server(profile, &server_id);
    }

    Ok((
        json!({
            "action": "mcpImport",
            "mode": "changed",
            "rows": [{
                "serverId": server_id,
                "handle": handle,
                "name": name,
                "transport": transport,
                "target": target,
                "on": next_on,
                "secretCount": 0,
            }],
            "errors": 0,
        }),
        Some(next_val),
    ))
}

fn validate_directory_scope(data: &Map<String, Value>) -> Result<(), &'static str> {
    exact_keys(
        data,
        &[
            "action",
            "q",
            "kind",
            "sort",
            "runtimeTier",
            "publisher",
            "category",
            "cursor",
            "refresh",
        ],
    )?;
    if let Some(q) = data.get("q") {
        let s = q.as_str().ok_or("invalid_request")?;
        if s.trim().is_empty() || s.len() > MAX_QUERY_CHARS || has_forbidden_chars(s) {
            return Err("invalid_request");
        }
    }
    if let Some(sort) = data.get("sort")
        && !matches!(sort.as_str(), Some("popular" | "recent" | "official"))
    {
        return Err("invalid_request");
    }
    if let Some(kind) = data.get("kind")
        && !kind.as_str().is_some_and(is_desktop_market_kind)
    {
        return Err("invalid_request");
    }
    if let Some(publisher) = data.get("publisher")
        && !publisher.as_str().is_some_and(is_valid_handle)
    {
        return Err("invalid_request");
    }
    if let Some(category) = data.get("category")
        && !category.as_str().is_some_and(is_valid_category_param)
    {
        return Err("invalid_request");
    }
    if let Some(cursor) = data.get("cursor")
        && !cursor.as_str().is_some_and(is_valid_directory_cursor)
    {
        return Err("invalid_request");
    }
    if let Some(tier) = data.get("runtimeTier")
        && !matches!(tier.as_u64(), Some(1 | 2 | 3))
    {
        return Err("invalid_request");
    }
    if let Some(refresh) = data.get("refresh")
        && !refresh.is_boolean()
    {
        return Err("invalid_request");
    }
    Ok(())
}
