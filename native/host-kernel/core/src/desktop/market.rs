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
//! `marketplace/kettu-skills/`, and `avatar-packs/`).
//! Any action requiring live network/registry refresh, community directory/search,
//! OAuth, encrypted keystore decryption, live MCP router or external MCP bridge
//! control, active terminal symlink/takeover synchronization, Tier 3 scriptless
//! native extensions (`nativeext.*`), or remote hosting returns `Err("needs_host")`
//! before any side effect.

mod builtin;
mod switches;
pub use switches::switch_servers;
mod turn_skills;
pub use turn_skills::{agent_skill, required_skills};
mod catalog;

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
    let tools = catalog["tools"].as_array_mut().ok_or(NEEDS_HOST)?;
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
            .ok_or(NEEDS_HOST)?;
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
pub(super) mod text;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde_json::{Map, Value, json};

pub use self::builtin::MarketListenerStatus;
use self::builtin::{
    BuiltinFeatureFlags, build_builtin_mcp, builtin_skills_wire, handle_builtin_agents,
    profile_account_signed_in,
};
use self::catalog::{
    handle_top_mcp_detail, load_mcp_catalog_cache, load_profile_workflow_cards,
    load_skills_catalog_overview, project_mcp_server_statuses,
};
use self::servers::{
    exact_keys, guard_nativeext_action, handle_add_or_avatars_action, handle_edit_builtin,
    handle_servers_action,
};
use self::skills::{
    handle_skills_action, handle_top_builtin_skill_detail, handle_top_skill_detail,
};
use self::storage::{NEEDS_HOST, current_epoch_ms, load_effective_settings};
use self::text::{
    MAX_ABOUT_CHARS, MAX_ID_CHARS, MAX_MCP_PASTE_CHARS, MAX_QUERY_CHARS, has_forbidden_chars,
    has_unsafe_paste_chars, is_desktop_market_kind, is_hex_prefixed_handle, is_marketplace_address,
    is_safe_mcp_id, is_safe_mcp_notice_id, is_valid_category_param, is_valid_directory_cursor,
    is_valid_handle, is_valid_listing_id, is_valid_skill_name, strict_tool_name,
};

/// Dispatches a local desktop `"market"` service request.
///
/// Accepts the locked profile directory (`profile`), raw `settings.json` JSON (`raw`),
/// and the untrusted request payload (`data`). Returns the exact wire `data` reply
/// matching `native/desktop/preview/live-market.ts`, a safe static error code
/// (`"invalid_request"`, `"unexpected_field"`, `"unsupported_op"`, `"not_found"`,
/// `"operation_restricted"`, `"empty_text"`, `"text_too_long"`, `"request_failed"`),
/// or `Err("needs_host")` before any mutation when the live Node host is required.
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
                return Err(NEEDS_HOST);
            }
            _ => return Err("unsupported_op"),
        }
    }

    let reply = handle_top_level(profile, raw, action, body, listener_status)?;
    Ok((reply, None))
}

fn handle_top_level<F>(
    profile: &Path,
    raw: &Value,
    action: &str,
    data: &Map<String, Value>,
    listener_status: F,
) -> Result<Value, &'static str>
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
            handle_overview(profile, raw, listener_status)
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
            handle_discover(profile, raw, source, mode)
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
            if let Some(k) = data.get("kind")
                && !matches!(k.as_str(), Some("all" | "skills" | "mcp" | "workflows"))
            {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
        }
        "communityPage" => {
            validate_directory_scope(data)?;
            let settings = load_effective_settings(profile, raw)?;
            if !settings.cloud_enabled {
                return Err("operation_restricted");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            match kind {
                "builtin-kettu" => {
                    if id != "kettu" {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    if settings.hosting_enabled {
                        return Err(NEEDS_HOST);
                    }
                    let signed_in = profile_account_signed_in(profile, &settings);
                    let flags = BuiltinFeatureFlags::from_profile(profile, &settings, signed_in)?;
                    let live = listener_status();
                    let builtin = build_builtin_mcp(&settings, &flags, live.as_ref());
                    Ok(json!({
                        "action": "detail",
                        "kind": "builtin-kettu",
                        "id": "kettu",
                        "missing": false,
                        "detail": {
                            "kind": "builtin-kettu",
                            "builtin": builtin,
                        },
                    }))
                }
                "community" => {
                    if !is_valid_listing_id(id) {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    if !settings.cloud_enabled {
                        return Err("operation_restricted");
                    }
                    Err(NEEDS_HOST)
                }
                "builtin-skill" => {
                    if !is_valid_skill_name(id) {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    if settings.hosting_enabled {
                        return Err(NEEDS_HOST);
                    }
                    handle_top_builtin_skill_detail(profile, &settings, id)
                }
                "mcp" => {
                    if !is_safe_mcp_id(id) {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    handle_top_mcp_detail(profile, &settings, id)
                }
                "skill" => {
                    if id.contains("..") || id.contains('\\') || id.chars().any(char::is_whitespace)
                    {
                        return Err("invalid_request");
                    }
                    let settings = load_effective_settings(profile, raw)?;
                    handle_top_skill_detail(profile, &settings, id)
                }
                _ => Err("invalid_request"),
            }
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
            Err(NEEDS_HOST)
        }
        "checkMcpServer"
        | "reconnectSessionMcp"
        | "connectMcpOAuth"
        | "reopenMcpOAuth"
        | "cancelMcpOAuth" => {
            exact_keys(data, &["action", "serverId"])?;
            let server_id = data
                .get("serverId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !is_safe_mcp_id(server_id) {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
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
                || !names
                    .iter()
                    .all(|n| n.as_str().and_then(strict_tool_name).is_some())
            {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "builtinAgents" => {
            exact_keys(data, &["action"])?;
            let settings = load_effective_settings(profile, raw)?;
            if settings.hosting_enabled {
                return Err(NEEDS_HOST);
            }
            handle_builtin_agents(profile, &settings)
        }
        "mcpDiscoveryNotice"
        | "externalMcpStatus"
        | "rotateExternalToken"
        | "retryBuiltinMcp"
        | "manualMcp"
        | "discardMcp" => {
            exact_keys(data, &["action"])?;
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "updateCliAgents" => {
            exact_keys(data, &["action", "enabled"])?;
            if !data.get("enabled").is_some_and(Value::is_boolean) {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "discoverMcp" => {
            exact_keys(data, &["action", "confirmed"])?;
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
    if settings.hosting_enabled {
        return Err(NEEDS_HOST);
    }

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
    // Genuine remote refreshes always stay on the live JS/Node host path.
    if mode == "refresh" {
        return Err(NEEDS_HOST);
    }
    let settings = load_effective_settings(profile, raw)?;
    if settings.hosting_enabled {
        return Err(NEEDS_HOST);
    }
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

    let already_ready = match source {
        "catalog" => mcp_catalog.is_fresh,
        "skills" => skills_catalog.is_fresh,
        "community" => !settings.cloud_enabled,
        "all" => mcp_catalog.is_fresh && skills_catalog.is_fresh && !settings.cloud_enabled,
        _ => false,
    };
    if !already_ready {
        return Err(NEEDS_HOST);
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
