//! Read-only profile cache and persisted session readers for the desktop
//! `"commands"` service:
//! - `<profile>/state/agent-options.json` (`commands[agentId].byFolder` / `latest`)
//! - `<profile>/state/project-hooks.json` (`hasSkipped` gate)
//! - `<profile>/state/sessions.json`, `running-sessions.json`, `sessions-unreadable.json`
//! - `<profile>/state/threads.db` (`threads.session_json.commands`)

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde_json::{Map, Value};

use crate::desktop::agents::catalog::is_agent_id;
use crate::desktop::read_database;

use super::wire::{
    MAX_COMMANDS, MAX_DESC_CHARS, MAX_HINT_CHARS, NEEDS_HOST, SlashCommand, has_forbidden_control,
    is_regular_single_link_file, normalize_single_line, parse_agent_commands, parse_command_name,
    path_key, probe_rel_entry, read_safe_json_rel,
};

pub(crate) const HOST_IS_WINDOWS: bool = cfg!(windows);

const MAX_AGENT_OPTIONS_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SESSIONS: usize = 20_000;
const MAX_SESSION_JSON_BYTES: usize = 4 * 1024 * 1024;
const AGENT_OPTIONS_VERSION: u64 = 1;
const SESSIONS_VERSION: u64 = 1;
const RUNNING_SESSIONS_VERSION: u64 = 1;
const PROJECT_HOOKS_VERSION: u64 = 2;
const THREAD_DB_SCHEMA_VERSION: i64 = 20;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 2_000;

#[derive(Debug)]
pub(crate) enum PreparedProject {
    Scratch,
    Authorized {
        project_path: String,
        project_owner: Option<String>,
    },
}

#[derive(Debug)]
pub(crate) struct BoundSession {
    pub(crate) agent_id: String,
    pub(crate) acp_session_id: String,
    pub(crate) import_tier_replica: bool,
    pub(crate) archived: bool,
}

impl BoundSession {
    pub(crate) fn has_readable_stored_thread(&self) -> bool {
        !self.acp_session_id.is_empty() || self.import_tier_replica
    }
}

/// Resolves and authorizes the project context of a locally held prepared session
/// against the broker's authorized `projects` list.
pub(crate) fn resolve_prepared_project(
    profile: &Path,
    raw: &Value,
    held: &Map<String, Value>,
    projects: &[(String, String)],
) -> Result<PreparedProject, &'static str> {
    match held.get("projectPath") {
        Some(Value::String(pp)) => {
            let authorized = match_authorized_project(pp, projects).ok_or(NEEDS_HOST)?;
            Ok(PreparedProject::Authorized {
                project_path: authorized.to_owned(),
                project_owner: None,
            })
        }
        None | Some(Value::Null) => match held.get("parentId") {
            None | Some(Value::Null) => Ok(PreparedProject::Scratch),
            Some(Value::String(parent_id)) if !parent_id.is_empty() => {
                resolve_parent_project(profile, raw, parent_id, projects)
            }
            _ => Err(NEEDS_HOST),
        },
        _ => Err(NEEDS_HOST),
    }
}

fn match_authorized_project<'a>(
    raw_path: &str,
    projects: &'a [(String, String)],
) -> Option<&'a str> {
    let target_key = path_key(Path::new(raw_path), HOST_IS_WINDOWS)?;
    projects.iter().find_map(|(path, _)| {
        let key = path_key(Path::new(path), HOST_IS_WINDOWS)?;
        (key == target_key).then_some(path.as_str())
    })
}

fn resolve_parent_project(
    profile: &Path,
    raw: &Value,
    parent_id: &str,
    projects: &[(String, String)],
) -> Result<PreparedProject, &'static str> {
    check_host_sessions_idle(profile)?;
    let sessions = load_sessions_map(profile)?;
    let parent = sessions.get(parent_id).ok_or(NEEDS_HOST)?;

    if has_archived_or_cycle(parent_id, parent, &sessions)?
        || is_side_session(parent)
        || has_bot_or_remote_tools(parent)
    {
        return Err(NEEDS_HOST);
    }

    let parent_path = parent
        .get("projectPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(NEEDS_HOST)?;
    let parent_owner = match parent.get("projectOwner") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => return Err(NEEDS_HOST),
    };

    if is_parent_scratch(profile, raw, parent, parent_path)? {
        return Ok(PreparedProject::Scratch);
    }

    let owner_candidate = parent_owner.unwrap_or(parent_path);
    let authorized_owner = match_authorized_project(owner_candidate, projects).ok_or(NEEDS_HOST)?;
    if parent_owner.is_some() {
        // Multi-folder / worktree child whose projectOwner is authorized: ensure the
        // session's own path is either authorized directly or strictly inside the owner.
        let allowed = match_authorized_project(parent_path, projects).is_some()
            || is_same_or_child_path(parent_path, authorized_owner);
        if !allowed {
            return Err(NEEDS_HOST);
        }
        Ok(PreparedProject::Authorized {
            project_path: parent_path.to_owned(),
            project_owner: Some(authorized_owner.to_owned()),
        })
    } else {
        Ok(PreparedProject::Authorized {
            project_path: authorized_owner.to_owned(),
            project_owner: None,
        })
    }
}

fn is_parent_scratch(
    profile: &Path,
    raw: &Value,
    parent: &Map<String, Value>,
    parent_path: &str,
) -> Result<bool, &'static str> {
    if parent.get("scratch").and_then(Value::as_bool) == Some(true) {
        return Ok(true);
    }
    if raw
        .get("general")
        .and_then(Value::as_object)
        .and_then(|g| g.get("scratchRoot"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        // Custom scratch roots require host-side realpath classification.
        return Err(NEEDS_HOST);
    }
    let default_scratch = profile.join("scratch");
    if let (Some(scratch_key), Some(parent_key)) = (
        path_key(&default_scratch, HOST_IS_WINDOWS),
        path_key(Path::new(parent_path), HOST_IS_WINDOWS),
    ) && is_child_key(&parent_key, &scratch_key)
    {
        return Ok(true);
    }
    Ok(false)
}

fn is_same_or_child_path(candidate: &str, root: &str) -> bool {
    let (Some(cand_key), Some(root_key)) = (
        path_key(Path::new(candidate), HOST_IS_WINDOWS),
        path_key(Path::new(root), HOST_IS_WINDOWS),
    ) else {
        return false;
    };
    cand_key == root_key || is_child_key(&cand_key, &root_key)
}

fn is_child_key(child: &str, parent: &str) -> bool {
    let sep = if HOST_IS_WINDOWS { '\\' } else { '/' };
    let Some(rest) = child.strip_prefix(parent) else {
        return false;
    };
    if parent.ends_with(sep) {
        !rest.is_empty()
    } else {
        rest.starts_with(sep) && rest.len() > 1
    }
}

/// Rejects local cache reuse when `<profile>/state/project-hooks.json` records a
/// skipped settings/hooks decision for `(folder_key, harness)` or is corrupt.
pub(crate) fn check_project_hooks_not_skipped(
    profile: &Path,
    folder_key: &str,
    harness: &str,
) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "project-hooks.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(PROJECT_HOOKS_VERSION) {
        return Err(NEEDS_HOST);
    }
    let folders = obj
        .get("folders")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let answers = folders.get(folder_key).or_else(|| {
        if HOST_IS_WINDOWS {
            folders.iter().find_map(|(k, v)| {
                (path_key(Path::new(k), true).as_deref() == Some(folder_key)).then_some(v)
            })
        } else {
            None
        }
    });
    let Some(answers) = answers else {
        return Ok(());
    };
    let map = answers.as_object().ok_or(NEEDS_HOST)?;
    if let Some(entry) = map.get(harness) {
        let decision = entry
            .as_object()
            .and_then(|e| e.get("decision"))
            .and_then(Value::as_str)
            .ok_or(NEEDS_HOST)?;
        if decision == "skip" {
            return Err(NEEDS_HOST);
        }
    }
    Ok(())
}

/// Reads cached agent-native slash commands from `<profile>/state/agent-options.json`,
/// matching `parseAgentOptionsFileWith` and `readCachedCommandsEntry` in
/// `src/agent-host/agent-options-codec.ts`.
pub(crate) fn load_cached_agent_commands(
    profile: &Path,
    agent_id: &str,
    folder_key: Option<&str>,
) -> Result<Option<Vec<SlashCommand>>, &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "agent-options.json"],
        MAX_AGENT_OPTIONS_BYTES,
    )?
    else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(AGENT_OPTIONS_VERSION) {
        return Err(NEEDS_HOST);
    }
    if !obj.get("agents").is_some_and(Value::is_object) {
        return Err(NEEDS_HOST);
    }
    let Some(commands_val) = obj.get("commands") else {
        return Ok(None);
    };
    let commands_map = commands_val.as_object().ok_or(NEEDS_HOST)?;
    let Some(entry) = commands_map.get(agent_id).and_then(Value::as_object) else {
        return Ok(None);
    };

    let latest = parse_cached_slash_commands(entry.get("latest"));
    if latest.is_empty() {
        return Ok(None);
    }

    if let (Some(fk), Some(by_folder)) =
        (folder_key, entry.get("byFolder").and_then(Value::as_object))
    {
        let folder_val = by_folder.get(fk).or_else(|| {
            if HOST_IS_WINDOWS {
                by_folder.iter().find_map(|(k, v)| {
                    (path_key(Path::new(k), true).as_deref() == Some(fk)).then_some(v)
                })
            } else {
                None
            }
        });
        let folder_list = parse_cached_slash_commands(folder_val);
        if !folder_list.is_empty() {
            return Ok(Some(folder_list));
        }
    }

    Ok(Some(latest))
}

/// Parses a cached `SlashCommand[]` array per `slashCommandOf` and `stripKettuToolSkills`
/// in `src/agent-host/agent-options-codec.ts`.
fn parse_cached_slash_commands(raw: Option<&Value>) -> Vec<SlashCommand> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .and_then(parse_command_name)
        else {
            continue;
        };
        let Some(raw_desc) = obj.get("description").and_then(Value::as_str) else {
            continue;
        };
        let is_skill = obj.get("kind").and_then(Value::as_str) == Some("skill");
        if let Some(source) = obj.get("source").and_then(Value::as_object) {
            match source.get("kind").and_then(Value::as_str) {
                Some("plugin") => continue,
                Some("kettu") if is_skill => continue,
                _ => {}
            }
        }
        let description = if has_forbidden_control(raw_desc) {
            String::new()
        } else {
            normalize_single_line(raw_desc, MAX_DESC_CHARS)
        };
        let input_hint = obj
            .get("inputHint")
            .and_then(Value::as_str)
            .filter(|s| !has_forbidden_control(s))
            .map(|s| normalize_single_line(s, MAX_HINT_CHARS))
            .filter(|s| !s.is_empty());

        out.push(SlashCommand {
            name,
            description,
            input_hint,
            is_skill,
        });
        if out.len() >= MAX_COMMANDS {
            break;
        }
    }
    out
}

/// Validates and loads a bound session's metadata from `<profile>/state/sessions.json`.
pub(crate) fn load_bound_session(
    profile: &Path,
    session_id: &str,
) -> Result<BoundSession, &'static str> {
    check_host_sessions_idle(profile)?;
    let sessions = load_sessions_map(profile)?;
    let rec = sessions.get(session_id).ok_or(NEEDS_HOST)?;

    // Unlisted side sessions are never exposed via the desktop session directory.
    if is_side_session(rec) {
        return Err(NEEDS_HOST);
    }

    // Pending agent takeover carry requires live host session reconciliation.
    if rec
        .get("carry")
        .and_then(Value::as_object)
        .and_then(|c| c.get("entryId"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return Err(NEEDS_HOST);
    }

    let agent_id = rec
        .get("agentId")
        .and_then(Value::as_str)
        .filter(|id| is_agent_id(id))
        .ok_or(NEEDS_HOST)?
        .to_owned();
    let acp_session_id = rec
        .get("acpSessionId")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?
        .to_owned();
    let import_tier_replica = rec
        .get("importInfo")
        .and_then(Value::as_object)
        .and_then(|info| info.get("tier"))
        .and_then(Value::as_str)
        == Some("replica");
    let archived = parse_archived_flag(rec.get("archivedAt"))?;

    if !archived && has_archived_ancestor_or_cycle(session_id, rec, &sessions)? {
        // If an ancestor is archived while this child lacks its own archivedAt,
        // delegate to the host to match its exact SessionSummary projection.
        return Err(NEEDS_HOST);
    }

    Ok(BoundSession {
        agent_id,
        acp_session_id,
        import_tier_replica,
        archived,
    })
}

fn is_side_session(rec: &Map<String, Value>) -> bool {
    rec.get("side")
        .and_then(Value::as_object)
        .and_then(|s| s.get("of"))
        .and_then(Value::as_str)
        .is_some_and(|of| !of.is_empty())
}

fn has_bot_or_remote_tools(rec: &Map<String, Value>) -> bool {
    ["bot", "startedBy", "botTools", "remoteStartedBy"]
        .iter()
        .any(|key| rec.get(*key).is_some_and(|v| !v.is_null()))
}

fn parse_archived_flag(value: Option<&Value>) -> Result<bool, &'static str> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(v) => {
            if v.as_u64().is_some_and(|n| n <= 9_007_199_254_740_991) {
                Ok(true)
            } else {
                Err(NEEDS_HOST)
            }
        }
    }
}

fn has_archived_or_cycle(
    session_id: &str,
    rec: &Map<String, Value>,
    sessions: &HashMap<String, Map<String, Value>>,
) -> Result<bool, &'static str> {
    if parse_archived_flag(rec.get("archivedAt"))? {
        return Ok(true);
    }
    has_archived_ancestor_or_cycle(session_id, rec, sessions)
}

fn has_archived_ancestor_or_cycle(
    session_id: &str,
    rec: &Map<String, Value>,
    sessions: &HashMap<String, Map<String, Value>>,
) -> Result<bool, &'static str> {
    let mut seen = HashSet::new();
    seen.insert(session_id);
    let mut parent_opt = rec.get("parentId").and_then(Value::as_str);
    while let Some(pid) = parent_opt {
        if !seen.insert(pid) {
            return Err(NEEDS_HOST);
        }
        let Some(parent) = sessions.get(pid) else {
            break;
        };
        if parse_archived_flag(parent.get("archivedAt"))? {
            return Ok(true);
        }
        parent_opt = parent.get("parentId").and_then(Value::as_str);
    }
    Ok(false)
}

/// Reads persisted `session_json.commands` for a cold bound session from
/// `<profile>/state/threads.db`, matching `ThreadPages.storedSnapshot`.
pub(crate) fn load_stored_session_commands(
    profile: &Path,
    session_id: &str,
    record: &BoundSession,
) -> Result<Vec<SlashCommand>, &'static str> {
    if !record.has_readable_stored_thread() {
        return Ok(Vec::new());
    }

    let db_entry = probe_rel_entry(profile, &["state", "threads.db"])?;
    let wal_entry = probe_rel_entry(profile, &["state", "threads.db-wal"])?;
    let shm_entry = probe_rel_entry(profile, &["state", "threads.db-shm"])?;
    let journal_entry = probe_rel_entry(profile, &["state", "threads.db-journal"])?;

    for sidecar in [&wal_entry, &shm_entry, &journal_entry] {
        if let Some((_, meta)) = sidecar
            && !is_regular_single_link_file(meta)
        {
            return Err(NEEDS_HOST);
        }
    }

    let Some((db_path, db_meta)) = db_entry else {
        return Err(NEEDS_HOST);
    };

    if !is_regular_single_link_file(&db_meta) {
        return Err(NEEDS_HOST);
    }
    if let Some((_, jmeta)) = journal_entry
        && jmeta.len() > 0
    {
        return Err(NEEDS_HOST);
    }

    let conn = read_database(&db_path)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| NEEDS_HOST)?;
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))
        .map_err(|_| NEEDS_HOST)?;
    if user_version != THREAD_DB_SCHEMA_VERSION {
        return Err(NEEDS_HOST);
    }

    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT agent_id, acp_session_id, \
             CASE WHEN length(CAST(session_json AS BLOB)) <= ?2 THEN session_json ELSE NULL END \
             FROM threads WHERE session_id = ?1",
            rusqlite::params![session_id, MAX_SESSION_JSON_BYTES as i64],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;

    let Some((stored_agent_id, stored_acp_session_id, maybe_session_json)) = row else {
        return Err(NEEDS_HOST);
    };

    if stored_agent_id != record.agent_id || stored_acp_session_id != record.acp_session_id {
        return Err(NEEDS_HOST);
    }
    let Some(raw_session_json) = maybe_session_json else {
        return Err(NEEDS_HOST);
    };
    if raw_session_json.len() > MAX_SESSION_JSON_BYTES {
        return Err(NEEDS_HOST);
    }
    let parsed: Value = serde_json::from_str(&raw_session_json).map_err(|_| NEEDS_HOST)?;
    let commands = parsed
        .as_object()
        .and_then(|o| o.get("commands"))
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    Ok(parse_agent_commands(commands))
}

fn check_host_sessions_idle(profile: &Path) -> Result<(), &'static str> {
    if probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some() {
        return Err(NEEDS_HOST);
    }
    if let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        let obj = raw.as_object().ok_or(NEEDS_HOST)?;
        if obj.get("version").and_then(Value::as_u64) != Some(RUNNING_SESSIONS_VERSION) {
            return Err(NEEDS_HOST);
        }
        let active = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or(NEEDS_HOST)?;
        if !active.is_empty() {
            return Err(NEEDS_HOST);
        }
    }
    Ok(())
}

fn load_sessions_map(profile: &Path) -> Result<HashMap<String, Map<String, Value>>, &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Err(NEEDS_HOST);
    };
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(SESSIONS_VERSION) {
        return Err(NEEDS_HOST);
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    if list.len() > MAX_SESSIONS {
        return Err(NEEDS_HOST);
    }
    let mut map = HashMap::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(NEEDS_HOST)?;
        if map.insert(id.to_owned(), rec.clone()).is_some() {
            return Err(NEEDS_HOST);
        }
    }
    Ok(map)
}
