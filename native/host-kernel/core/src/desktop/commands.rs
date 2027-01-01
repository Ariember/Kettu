//! Local pure-Rust desktop `"commands"` service for fresh drafts, locally
//! prepared sessions, and cold persisted sessions.
//!
//! Mirrors `native/desktop/preview/live-commands.ts`, `src/agent-host/commands/*`,
//! `src/agent-host/agent-options-codec.ts`, `src/agent-host/project-skills.ts`,
//! and `src/agent-host/marketplace/skills.ts`:
//! - Strictly validates wire request payloads (`action == "list"`, optional
//!   `commandsHandle`) and rejects conflicts, unexpected fields, unsupported
//!   actions, and `fake-agent` sessions before touching disk.
//! - Loads user slash commands from `<profile>/marketplace/commands/*.md`
//!   (frontmatter description, argument parameter hints, and prompt validation).
//! - For locally prepared sessions held by `catalog/management/sessions/local.rs`,
//!   reuses valid cached built-in agent commands from
//!   `<profile>/state/agent-options.json` (falling back to the built-in harness
//!   command catalog when uncached) and merges authorized project skills and
//!   enabled on-disk user/marketplace skills.
//! - For bound sessions, returns archived state directly, reads persisted
//!   `session_json.commands` from `<profile>/state/threads.db` when idle, or
//!   reports `agentState: "failed"` with user commands preserved when a snapshot
//!   cannot be loaded.
//! - Read-only throughout with zero side effects and explicit domain errors.

mod cache;
mod skills;
mod user_commands;
mod wire;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id, is_trackable_builtin_agent};

use self::cache::{
    HOST_IS_WINDOWS, PreparedProject, builtin_agent_catalog_commands, is_project_hooks_skipped,
    load_bound_session, load_cached_agent_commands, load_stored_session_commands,
    resolve_prepared_project,
};
use self::skills::{load_marketplace_skills, load_project_skills};
use self::user_commands::load_user_commands;
use self::wire::{
    agent_display_name, merge_wire_commands, parse_agent_commands, parse_request, path_key,
    validate_profile_dir,
};

/// Handles one `"commands"` desktop service request synchronously on the host thread.
///
/// - `profile`: resolved Oinas profile directory.
/// - `raw`: raw `<profile>/settings.json` JSON value.
/// - `data`: raw wire service request JSON (`{ "action": "list", "commandsHandle"?: ... }`).
/// - `session`: bound listed session id for the requesting row, or `None` for drafts.
/// - `prepared`: holder value owned by `catalog/management/sessions/local.rs`.
/// - `projects`: authorized `(path, handle)` project list from broker state.
pub fn service(
    profile: &Path,
    raw: &Value,
    data: &Value,
    session: Option<&str>,
    prepared: &Value,
    projects: &[(String, String)],
) -> Result<Value, &'static str> {
    let req = parse_request(data)?;
    let session_id = session.filter(|s| !s.is_empty());

    if req.commands_handle.is_some() && session_id.is_some() {
        return Err("conflict");
    }

    let profile_exists = validate_profile_dir(profile)?;

    if let Some(req_handle) = req.commands_handle.as_deref() {
        return handle_prepared(profile, profile_exists, raw, req_handle, prepared, projects);
    }

    if let Some(sid) = session_id {
        return handle_bound_session(profile, profile_exists, sid);
    }

    // Fresh draft without a prepared session handle: only local user commands apply.
    let kettu_commands = if profile_exists {
        load_user_commands(profile)?
    } else {
        Vec::new()
    };
    let merged = merge_wire_commands(&kettu_commands, &[], None);
    Ok(build_list_response(
        false, None, None, "draft", None, merged,
    ))
}

fn handle_prepared(
    profile: &Path,
    profile_exists: bool,
    raw: &Value,
    req_handle: &str,
    prepared: &Value,
    projects: &[(String, String)],
) -> Result<Value, &'static str> {
    let held = extract_held_prepared(prepared);
    let Some(held) = held.filter(|obj| {
        obj.get("commandsHandle")
            .and_then(Value::as_str)
            .is_some_and(|h| h == req_handle)
    }) else {
        return Err("conflict");
    };

    let agent_id = held
        .get("agentId")
        .and_then(Value::as_str)
        .filter(|id| is_agent_id(id))
        .ok_or("request_failed")?;
    if harness_of(agent_id) == "fake-agent" {
        return Err("operation_restricted");
    }
    let agent_name = agent_display_name(agent_id);

    // If the holder already carries an explicit command list or explicit failure marker
    // (mirroring live-session-controls-lifecycle.ts), honor it directly.
    if let Some(explicit) = held.get("commands") {
        let kettu_commands = if profile_exists {
            load_user_commands(profile)?
        } else {
            Vec::new()
        };
        return match explicit {
            Value::Null => {
                let merged = merge_wire_commands(&kettu_commands, &[], Some(&agent_name));
                Ok(build_list_response(
                    false,
                    Some(agent_id),
                    Some(&agent_name),
                    "failed",
                    Some("snapshot_failed"),
                    merged,
                ))
            }
            Value::Array(items) => {
                let mut agent_commands = parse_agent_commands(items);
                agent_commands.retain(|cmd| cmd.name != "btw");
                let merged =
                    merge_wire_commands(&kettu_commands, &agent_commands, Some(&agent_name));
                Ok(build_list_response(
                    false,
                    Some(agent_id),
                    Some(&agent_name),
                    "loaded",
                    None,
                    merged,
                ))
            }
            _ => Err("snapshot_failed"),
        };
    }

    let project_ctx = resolve_prepared_project(profile, raw, held, projects)?;
    let (folder_key, hooks_skipped) = match &project_ctx {
        PreparedProject::Scratch => (None, false),
        PreparedProject::Authorized { project_path, .. } => {
            let key = path_key(Path::new(project_path), HOST_IS_WINDOWS).ok_or("invalid_path")?;
            let skipped = if profile_exists {
                is_project_hooks_skipped(profile, &key, harness_of(agent_id))?
            } else {
                false
            };
            (Some(key), skipped)
        }
    };

    let cached_commands = if profile_exists && is_trackable_builtin_agent(agent_id) {
        load_cached_agent_commands(
            profile,
            agent_id,
            if hooks_skipped {
                None
            } else {
                folder_key.as_deref()
            },
        )?
    } else {
        None
    };
    let mut agent_commands =
        cached_commands.unwrap_or_else(|| builtin_agent_catalog_commands(agent_id));

    // Draft sessions have no active conversation yet; omit /btw like live-session-controls.
    agent_commands.retain(|cmd| cmd.name != "btw");

    let mut seen: HashSet<String> = agent_commands.iter().map(|c| c.name.clone()).collect();

    if !hooks_skipped && let PreparedProject::Authorized { project_path, .. } = &project_ctx {
        for skill in load_project_skills(Path::new(project_path), agent_id) {
            if seen.insert(skill.name.clone()) {
                agent_commands.push(skill);
            }
        }
    }

    let tool_project = match &project_ctx {
        PreparedProject::Scratch => None,
        PreparedProject::Authorized {
            project_path,
            project_owner,
        } => Some(project_owner.as_deref().unwrap_or(project_path.as_str())),
    };
    if profile_exists {
        for skill in load_marketplace_skills(profile, raw, agent_id, tool_project)? {
            if seen.insert(skill.name.clone()) {
                agent_commands.push(skill);
            }
        }
    }

    let kettu_commands = if profile_exists {
        load_user_commands(profile)?
    } else {
        Vec::new()
    };
    let merged = merge_wire_commands(&kettu_commands, &agent_commands, Some(&agent_name));
    Ok(build_list_response(
        false,
        Some(agent_id),
        Some(&agent_name),
        "loaded",
        None,
        merged,
    ))
}

fn handle_bound_session(
    profile: &Path,
    profile_exists: bool,
    session_id: &str,
) -> Result<Value, &'static str> {
    if !profile_exists {
        return Err("not_found");
    }

    let record = load_bound_session(profile, session_id)?;
    if harness_of(&record.agent_id) == "fake-agent" {
        return Err("operation_restricted");
    }
    let agent_name = agent_display_name(&record.agent_id);
    let kettu_commands = load_user_commands(profile)?;

    if record.archived {
        let merged = merge_wire_commands(&kettu_commands, &[], Some(&agent_name));
        return Ok(build_list_response(
            true,
            Some(&record.agent_id),
            Some(&agent_name),
            "archived",
            None,
            merged,
        ));
    }

    match load_stored_session_commands(profile, session_id, &record) {
        Ok(agent_commands) => {
            let merged = merge_wire_commands(&kettu_commands, &agent_commands, Some(&agent_name));
            Ok(build_list_response(
                true,
                Some(&record.agent_id),
                Some(&agent_name),
                "loaded",
                None,
                merged,
            ))
        }
        Err("operation_restricted") => Err("operation_restricted"),
        Err(err_code) => {
            let merged = merge_wire_commands(&kettu_commands, &[], Some(&agent_name));
            Ok(build_list_response(
                true,
                Some(&record.agent_id),
                Some(&agent_name),
                "failed",
                Some(err_code),
                merged,
            ))
        }
    }
}

fn extract_held_prepared(prepared: &Value) -> Option<&Map<String, Value>> {
    let obj = prepared.as_object()?;
    if let Some(inner) = obj.get("prepared") {
        return inner.as_object();
    }
    if obj.contains_key("commandsHandle") {
        return Some(obj);
    }
    None
}

fn build_list_response(
    session_bound: bool,
    agent_id: Option<&str>,
    agent_name: Option<&str>,
    agent_state: &str,
    agent_error: Option<&str>,
    commands: Vec<Value>,
) -> Value {
    let mut out = Map::new();
    out.insert("action".into(), json!("list"));
    out.insert("sessionBound".into(), json!(session_bound));
    out.insert("agentId".into(), json!(agent_id));
    out.insert("agentName".into(), json!(agent_name));
    out.insert("agentState".into(), json!(agent_state));
    if let Some(err) = agent_error {
        out.insert("agentError".into(), json!(err));
    }
    out.insert("commands".into(), Value::Array(commands));
    Value::Object(out)
}
