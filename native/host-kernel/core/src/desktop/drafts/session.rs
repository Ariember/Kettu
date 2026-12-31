//! Session eligibility and authorization checks against `<profile>/state/sessions.json`.
//!
//! Mirrors `DraftsService.resolveEligibleSession()` in
//! `native/desktop/preview/live-drafts.ts` and `SessionManager` / `catalog.rs`
//! rules so cold drafts never read or write drafts for unbound, missing,
//! archived, child, fake-agent, side, routine, task, or bot-work sessions.

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;

use super::storage::{probe_rel_entry, read_safe_json_rel};
use super::{
    NEEDS_HOST, OPERATION_RESTRICTED, SESSION_CLOSED, SESSION_NOT_STARTED,
    is_valid_store_session_id,
};

const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS: usize = 20_000;
const SESSIONS_VERSION: u64 = 1;
const RUNNING_SESSIONS_VERSION: u64 = 1;

/// Verifies that `session` is bound to an active, eligible, non-archived
/// persisted session in `<profile>/state/sessions.json`.
pub(crate) fn resolve_eligible_session<'a>(
    profile: &Path,
    session: Option<&'a str>,
) -> Result<&'a str, &'static str> {
    let Some(session_id) = session.filter(|s| !s.is_empty()) else {
        return Err(SESSION_NOT_STARTED);
    };
    if !is_valid_store_session_id(session_id) {
        return Err(NEEDS_HOST);
    }

    // Verify profile directory exists and is not a symlink/reparse point.
    let Some(profile_meta) = super::storage::probe_profile_dir(profile)? else {
        return Err(SESSION_NOT_STARTED);
    };
    if !profile_meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Err(SESSION_NOT_STARTED);
    };
    if !state_meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    // Unreadable quarantine or active running sessions require the live host.
    if probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some() {
        return Err(NEEDS_HOST);
    }
    check_running_sessions_idle(profile)?;

    let Some(raw_sessions) = read_safe_json_rel(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Err(SESSION_NOT_STARTED);
    };

    let obj = raw_sessions.as_object().ok_or(NEEDS_HOST)?;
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

    let mut seen_ids = HashSet::with_capacity(list.len());
    let mut matched: Option<&serde_json::Map<String, Value>> = None;
    for item in list {
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        let id = rec.get("id").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
        if id.is_empty() || !seen_ids.insert(id) {
            return Err(NEEDS_HOST);
        }
        if id == session_id {
            matched = Some(rec);
        }
    }

    let rec = matched.ok_or(SESSION_NOT_STARTED)?;

    // Side sessions are not listed in the desktop session directory.
    if rec
        .get("side")
        .and_then(Value::as_object)
        .and_then(|s| s.get("of"))
        .and_then(Value::as_str)
        .is_some_and(|of| !of.is_empty())
    {
        return Err(SESSION_NOT_STARTED);
    }

    // Match TS resolveEligibleSession error precedence:
    // 1. archived -> session_closed
    // 2. child / parentId -> operation_restricted
    // 3. invalid agentId or fake-agent -> operation_restricted
    // 4. ineligible origin (only `user` and `bot_main` allowed) -> operation_restricted
    if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
        return Err(SESSION_CLOSED);
    }

    match rec.get("parentId") {
        None | Some(Value::Null) => {}
        Some(Value::String(_)) => return Err(OPERATION_RESTRICTED),
        Some(_) => return Err(NEEDS_HOST),
    }

    let agent_id = rec
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?;
    if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
        return Err(OPERATION_RESTRICTED);
    }

    let raw_origin = rec
        .get("origin")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?;
    if !matches!(
        raw_origin,
        "user" | "subagent" | "routine" | "task" | "bot_main" | "bot_work"
    ) {
        return Err(NEEDS_HOST);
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
    if !matches!(effective_origin, "user" | "bot_main") {
        return Err(OPERATION_RESTRICTED);
    }

    // Pending agent takeover carry requires host-side session view reconciliation.
    if rec
        .get("carry")
        .and_then(Value::as_object)
        .and_then(|c| c.get("entryId"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return Err(NEEDS_HOST);
    }

    Ok(session_id)
}

fn check_running_sessions_idle(profile: &Path) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json_rel(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(RUNNING_SESSIONS_VERSION) {
        return Err(NEEDS_HOST);
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    if !sessions.is_empty() {
        return Err(NEEDS_HOST);
    }
    Ok(())
}
