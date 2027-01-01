//! Reconciliation of `update-resume.json` and `state/running-sessions.json`
//! into `state/sessions.json`, matching TypeScript `RunningTurns::restore` and
//! `SessionManager::reconcileInterruptedOnStartup`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::catalog::session_write_guard;

use super::fs_safe::{
    ERR_HOST_START_FAILED, ERR_REQUEST_FAILED, MAX_SAFE_INT, path_key, read_safe_bytes,
    remove_file_checked, write_state_file_checked,
};

const UPDATE_RESUME_VERSION: u64 = 1;
const UPDATE_RESUME_MAX_AGE_MS: u64 = 30 * 60 * 1_000;
const UPDATE_RESUME_FUTURE_SKEW_MS: u64 = 60 * 1_000;
const UPDATE_RESUME_MAX_SESSIONS: usize = 100;

const RUNNING_SESSIONS_VERSION: u64 = 1;
const RUNNING_SESSIONS_MAX: usize = 200;

const SESSIONS_VERSION: u64 = 1;
const MAX_SESSIONS: usize = 20_000;
const PROJECTS_VERSION: u64 = 1;
const MAX_PROJECTS: usize = 4_096;

const MAX_SMALL_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
struct UpdateResumeSession {
    session_id: String,
    waiting_for_user: bool,
    waiting_background: bool,
    scheduled: bool,
}

#[derive(Clone, Debug)]
struct UpdateResumeManifest {
    created_at: u64,
    from_version: String,
    sessions: Vec<UpdateResumeSession>,
}

#[derive(Clone, Debug)]
struct HeldItem {
    item: Map<String, Value>,
    entry_id: String,
}

#[derive(Clone, Debug)]
struct HeldMessage {
    item: Map<String, Value>,
    entry_id: String,
    giving: bool,
    bot_turn: bool,
    batch: Vec<HeldItem>,
}

#[derive(Clone, Debug)]
struct RunningSessionSnapshot {
    session_id: String,
    waiting_for_user: bool,
    waiting_background: bool,
    scheduled: bool,
    message: Option<HeldMessage>,
    took: Option<Vec<String>>,
    unread: Vec<HeldItem>,
    channel_message: Option<String>,
    starting: Option<Map<String, Value>>,
}

#[derive(Clone, Debug)]
struct RunningSessionsDoc {
    updated_at: u64,
    graceful_shutdown: bool,
    sessions: Vec<RunningSessionSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InterruptedReason {
    Update,
    Restart,
    Crash,
}

impl InterruptedReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::Restart => "restart",
            Self::Crash => "crash",
        }
    }
}

#[derive(Clone, Debug)]
struct InterruptedCandidate {
    at: u64,
    reason: InterruptedReason,
    waiting_for_user: bool,
    waiting_background: bool,
    scheduled: bool,
    from_version: Option<String>,
}

struct ProjectEntry {
    primary_key: String,
    folder_keys: Vec<String>,
    archived: bool,
}

/// Reconciles `update-resume.json` and `state/running-sessions.json` into
/// `state/sessions.json`, committing `sessions.json` before clearing markers.
pub(super) fn recover_sessions(profile: &Path, now: u64) -> Result<(), &'static str> {
    let update_raw = read_safe_bytes(profile, &["update-resume.json"], MAX_SMALL_JSON_BYTES)?;
    let pending_update = match update_raw.as_deref() {
        Some(bytes) => {
            let parsed = parse_update_resume(bytes)?;
            is_fresh_update_resume(&parsed, now).then_some(parsed)
        }
        None => None,
    };

    let running_raw = read_safe_bytes(
        profile,
        &["state", "running-sessions.json"],
        MAX_SMALL_JSON_BYTES,
    )?;
    let previous = match running_raw.as_deref() {
        Some(bytes) => Some(parse_running_sessions(bytes)?),
        None => None,
    };

    let has_running_entries = previous.as_ref().is_some_and(|p| !p.sessions.is_empty());
    let needs_running_clear = previous
        .as_ref()
        .is_some_and(|p| !p.sessions.is_empty() || p.graceful_shutdown);
    let has_update_entries = pending_update.as_ref().is_some_and(|u| {
        !u.sessions.is_empty() || previous.as_ref().is_some_and(|p| p.graceful_shutdown)
    });

    if has_running_entries || has_update_entries {
        reconcile_sessions_index(profile, previous.as_ref(), pending_update.as_ref(), now)?;
    }

    // Only clear recovery markers after sessions.json has been durably committed.
    if needs_running_clear && let Some(original_running) = running_raw.as_deref() {
        let cleared = json!({
            "version": RUNNING_SESSIONS_VERSION,
            "updatedAt": now,
            "gracefulShutdown": false,
            "sessions": [],
        });
        let encoded = serde_json::to_vec(&cleared).map_err(|_| ERR_REQUEST_FAILED)?;
        write_state_file_checked(
            profile,
            "running-sessions.json",
            Some(original_running),
            &encoded,
            MAX_SMALL_JSON_BYTES,
        )?;
    }

    if let Some(original_update) = update_raw.as_deref() {
        remove_file_checked(
            profile,
            &["update-resume.json"],
            original_update,
            MAX_SMALL_JSON_BYTES,
        )?;
    }

    Ok(())
}

fn reconcile_sessions_index(
    profile: &Path,
    previous: Option<&RunningSessionsDoc>,
    pending_update: Option<&UpdateResumeManifest>,
    now: u64,
) -> Result<(), &'static str> {
    let _write_guard = session_write_guard()?;

    let original_bytes = read_safe_bytes(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?;

    let has_starting =
        previous.is_some_and(|p| p.sessions.iter().any(|item| item.starting.is_some()));

    let Some(mut root_obj) = (match original_bytes.as_deref() {
        Some(bytes) => {
            let parsed: Value = serde_json::from_slice(bytes).map_err(|_| ERR_HOST_START_FAILED)?;
            let obj = parsed.as_object().cloned().ok_or(ERR_HOST_START_FAILED)?;
            let version = obj
                .get("version")
                .and_then(json_safe_nonneg_u64)
                .ok_or(ERR_HOST_START_FAILED)?;
            if version != SESSIONS_VERSION {
                return Err(ERR_HOST_START_FAILED);
            }
            let list = obj
                .get("sessions")
                .and_then(Value::as_array)
                .ok_or(ERR_HOST_START_FAILED)?;
            if list.len() > MAX_SESSIONS {
                return Err(ERR_HOST_START_FAILED);
            }
            Some(obj)
        }
        None if has_starting => {
            let mut obj = Map::new();
            obj.insert("version".to_owned(), json!(SESSIONS_VERSION));
            obj.insert("sessions".to_owned(), Value::Array(Vec::new()));
            Some(obj)
        }
        None => None,
    }) else {
        return Ok(());
    };

    let sessions_arr = root_obj
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or(ERR_HOST_START_FAILED)?;

    // Validate existing session index structure and uniqueness before mutating.
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(sessions_arr.len());
    for (idx, entry) in sessions_arr.iter().enumerate() {
        let rec = entry.as_object().ok_or(ERR_HOST_START_FAILED)?;
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(ERR_HOST_START_FAILED)?;
        if index_by_id.insert(id.to_owned(), idx).is_some() {
            return Err(ERR_HOST_START_FAILED);
        }
    }

    let mut changed = false;

    // Phase 1: RunningTurns::restore (applies to every session in the index).
    if let Some(prev) = previous {
        for item in &prev.sessions {
            if let Some(starting) = &item.starting
                && !index_by_id.contains_key(&item.session_id)
            {
                // This snapshot can be the only copy of the first prompt.
                // Fail before either writing the index or clearing its markers.
                if sessions_arr.len() >= MAX_SESSIONS {
                    return Err(ERR_HOST_START_FAILED);
                }
                let idx = sessions_arr.len();
                sessions_arr.push(Value::Object(starting.clone()));
                index_by_id.insert(item.session_id.clone(), idx);
                changed = true;
            }
            let Some(&idx) = index_by_id.get(&item.session_id) else {
                continue;
            };
            let Some(rec) = sessions_arr[idx].as_object_mut() else {
                continue;
            };
            if restore_held_turn(rec, item) {
                changed = true;
            }
        }
    }

    // Phase 2: Build interrupted candidates and mark recoverable, non-archived sessions.
    let candidates = build_interrupted_candidates(previous, pending_update, now);
    if !candidates.is_empty() {
        let projects = load_projects_archive_state(profile)?;
        let archive_lookup = build_archive_lookup(sessions_arr);

        for (session_id, candidate) in &candidates {
            let Some(&idx) = index_by_id.get(session_id) else {
                continue;
            };
            let Some(rec) = sessions_arr[idx].as_object() else {
                continue;
            };
            if !is_recoverable_record(rec)
                || is_session_archived(session_id, &archive_lookup)
                || is_project_archived(rec, &projects)
            {
                continue;
            }
            let interrupted_val = build_interrupted_value(candidate);
            if let Some(rec_mut) = sessions_arr[idx].as_object_mut() {
                if rec_mut.get("interrupted") != Some(&interrupted_val) {
                    rec_mut.insert("interrupted".to_owned(), interrupted_val);
                    changed = true;
                }
            }
        }
    }

    if !changed {
        return Ok(());
    }

    let encoded = serde_json::to_vec(&Value::Object(root_obj)).map_err(|_| ERR_REQUEST_FAILED)?;
    write_state_file_checked(
        profile,
        "sessions.json",
        original_bytes.as_deref(),
        &encoded,
        MAX_SESSIONS_JSON_BYTES,
    )
}

fn restore_held_turn(record: &mut Map<String, Value>, item: &RunningSessionSnapshot) -> bool {
    let mut changed = false;

    if let Some(cm) = &item.channel_message {
        record.insert("channelMessage".to_owned(), Value::String(cm.clone()));
        changed = true;
    }

    if let Some(took) = &item.took {
        let took_set: HashSet<&str> = took.iter().map(String::as_str).collect();
        drop_queued_items(record, |queued| {
            queued
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| took_set.contains(id))
        });
        changed = true;
    }

    if !item.unread.is_empty() {
        let back: Vec<Value> = item
            .unread
            .iter()
            .map(|held| {
                let mut obj = held.item.clone();
                obj.insert(
                    "steeredEntry".to_owned(),
                    Value::String(held.entry_id.clone()),
                );
                Value::Object(obj)
            })
            .collect();
        let existing = take_queue_array(record, "pendingInterSession");
        let merged = back_in_line(existing, back);
        if !merged.is_empty() {
            record.insert("pendingInterSession".to_owned(), Value::Array(merged));
        }
        changed = true;
    }

    if let Some(message) = &item.message {
        put_back_message(record, message);
        changed = true;
    }

    changed
}

fn put_back_message(record: &mut Map<String, Value>, message: &HeldMessage) {
    if is_resume_item(&message.item) {
        if let Some(content) = message.item.get("content").and_then(Value::as_array)
            && content.len() > 2
        {
            record.insert(
                "unsureMessage".to_owned(),
                Value::Array(content[2..].to_vec()),
            );
        }
        return;
    }

    if message.giving {
        if message.bot_turn {
            return;
        }
        if let Some(content) = message.item.get("content") {
            record.insert("unsureMessage".to_owned(), content.clone());
        }
        if let Some(from) = message.item.get("from").filter(|v| !v.is_null()) {
            record.insert("unsureFrom".to_owned(), from.clone());
        } else {
            record.remove("unsureFrom");
        }
        return;
    }

    let back: Vec<Value> = if !message.batch.is_empty() {
        message
            .batch
            .iter()
            .map(|held| {
                let mut obj = held.item.clone();
                obj.insert(
                    "unsentEntry".to_owned(),
                    Value::String(held.entry_id.clone()),
                );
                Value::Object(obj)
            })
            .collect()
    } else {
        let mut obj = message.item.clone();
        obj.insert(
            "unsentEntry".to_owned(),
            Value::String(message.entry_id.clone()),
        );
        vec![Value::Object(obj)]
    };

    let back_ids: HashSet<&str> = back
        .iter()
        .filter_map(|v| v.as_object()?.get("id")?.as_str())
        .collect();
    let back_entries: HashSet<&str> = back
        .iter()
        .filter_map(|v| v.as_object()?.get("unsentEntry")?.as_str())
        .collect();

    drop_queued_items(record, |queued| {
        queued
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| back_ids.contains(id))
            || queued
                .get("unsentEntry")
                .and_then(Value::as_str)
                .is_some_and(|entry| back_entries.contains(entry))
    });

    let to_inter_session = message.bot_turn
        || !message.batch.is_empty()
        || (is_report_item(&message.item) && !has_channel_message(&message.item));
    let key = if to_inter_session {
        "pendingInterSession"
    } else {
        "queue"
    };
    let mut existing = take_queue_array(record, key);
    let mut merged = back;
    merged.append(&mut existing);
    record.insert(key.to_owned(), Value::Array(merged));
}

fn take_queue_array(record: &mut Map<String, Value>, key: &str) -> Vec<Value> {
    match record.remove(key) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

fn drop_queued_items(
    record: &mut Map<String, Value>,
    mut should_drop: impl FnMut(&Map<String, Value>) -> bool,
) {
    for key in ["queue", "pendingInterSession"] {
        let Some(arr) = record.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        arr.retain(|item| match item.as_object() {
            Some(obj) => !should_drop(obj),
            None => true,
        });
        if arr.is_empty() {
            record.remove(key);
        }
    }
}

/// Inserts `back` after urgent (`now: true`) items and before normal waiting items.
fn back_in_line(waiting: Vec<Value>, back: Vec<Value>) -> Vec<Value> {
    let back_ids: HashSet<String> = back
        .iter()
        .filter_map(|v| v.as_object()?.get("id")?.as_str().map(str::to_owned))
        .collect();
    let mut others: Vec<Value> = waiting
        .into_iter()
        .filter(|item| {
            item.as_object()
                .and_then(|o| o.get("id"))
                .and_then(Value::as_str)
                .is_none_or(|id| !back_ids.contains(id))
        })
        .collect();
    let at = others
        .iter()
        .position(|item| {
            item.as_object()
                .and_then(|o| o.get("now"))
                .and_then(Value::as_bool)
                != Some(true)
        })
        .unwrap_or(others.len());
    let tail = others.split_off(at);
    others.extend(back);
    others.extend(tail);
    others
}

fn build_interrupted_candidates(
    previous: Option<&RunningSessionsDoc>,
    pending_update: Option<&UpdateResumeManifest>,
    now: u64,
) -> BTreeMap<String, InterruptedCandidate> {
    let mut candidates = BTreeMap::new();

    if let Some(prev) = previous
        && !prev.sessions.is_empty()
    {
        let reason = if prev.graceful_shutdown {
            InterruptedReason::Restart
        } else {
            InterruptedReason::Crash
        };
        let at = if prev.updated_at > 0 {
            prev.updated_at
        } else {
            now
        };
        for item in &prev.sessions {
            let waiting_background = !item.waiting_for_user && item.waiting_background;
            candidates.insert(
                item.session_id.clone(),
                InterruptedCandidate {
                    at,
                    reason,
                    waiting_for_user: item.waiting_for_user,
                    waiting_background,
                    scheduled: item.scheduled,
                    from_version: None,
                },
            );
        }
    }

    if let Some(update) = pending_update {
        let update_at = if update.created_at > 0 {
            update.created_at
        } else {
            now
        };
        let from_version = (!update.from_version.is_empty()).then(|| update.from_version.clone());

        if previous.is_some_and(|p| p.graceful_shutdown) {
            for existing in candidates.values_mut() {
                existing.at = update_at;
                existing.reason = InterruptedReason::Update;
                existing.from_version = from_version.clone();
            }
        }

        for item in &update.sessions {
            let existing = candidates.get(&item.session_id);
            let waiting_for_user =
                item.waiting_for_user || existing.is_some_and(|e| e.waiting_for_user);
            let waiting_background = !waiting_for_user
                && (item.waiting_background || existing.is_some_and(|e| e.waiting_background));
            let scheduled = item.scheduled || existing.is_some_and(|e| e.scheduled);
            candidates.insert(
                item.session_id.clone(),
                InterruptedCandidate {
                    at: update_at,
                    reason: InterruptedReason::Update,
                    waiting_for_user,
                    waiting_background,
                    scheduled,
                    from_version: from_version.clone(),
                },
            );
        }
    }

    candidates
}

fn build_interrupted_value(candidate: &InterruptedCandidate) -> Value {
    let mut obj = Map::with_capacity(6);
    obj.insert("at".to_owned(), json!(candidate.at));
    obj.insert(
        "reason".to_owned(),
        Value::String(candidate.reason.as_str().to_owned()),
    );
    if candidate.waiting_for_user {
        obj.insert("waitingForUser".to_owned(), Value::Bool(true));
    }
    if candidate.waiting_background {
        obj.insert("waitingBackground".to_owned(), Value::Bool(true));
    }
    if candidate.scheduled {
        obj.insert("scheduled".to_owned(), Value::Bool(true));
    }
    if let Some(ver) = &candidate.from_version
        && !ver.is_empty()
    {
        obj.insert("fromVersion".to_owned(), Value::String(ver.clone()));
    }
    Value::Object(obj)
}

fn is_recoverable_record(rec: &Map<String, Value>) -> bool {
    let Some(agent_id) = rec.get("agentId").and_then(Value::as_str) else {
        return false;
    };
    if harness_of(agent_id) == "external" {
        return false;
    }
    let Some(raw_origin) = rec.get("origin").and_then(Value::as_str) else {
        return false;
    };
    // Persisted workflow task metadata forces origin to `task`.
    let effective_origin = if raw_origin == "user" && has_valid_task_ref(rec.get("task")) {
        "task"
    } else {
        raw_origin
    };
    matches!(effective_origin, "user" | "bot_main" | "bot_work")
}

fn has_valid_task_ref(value: Option<&Value>) -> bool {
    let Some(obj) = value.and_then(Value::as_object) else {
        return false;
    };
    obj.get("taskId").and_then(Value::as_str).is_some()
        && obj.get("stepId").and_then(Value::as_str).is_some()
        && obj.get("roundId").and_then(Value::as_str).is_some()
}

fn build_archive_lookup(sessions: &[Value]) -> HashMap<String, (Option<String>, bool)> {
    let mut map = HashMap::with_capacity(sessions.len());
    for entry in sessions {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let parent_id = rec
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let archived = rec.get("archivedAt").is_some_and(|v| !v.is_null());
        map.insert(id.to_owned(), (parent_id, archived));
    }
    map
}

fn is_session_archived(session_id: &str, lookup: &HashMap<String, (Option<String>, bool)>) -> bool {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut cursor = Some(session_id);
    while let Some(id) = cursor {
        if !seen.insert(id) {
            break;
        }
        let Some((parent_id, archived)) = lookup.get(id) else {
            break;
        };
        if *archived {
            return true;
        }
        cursor = parent_id.as_deref();
    }
    false
}

fn load_projects_archive_state(profile: &Path) -> Result<Vec<ProjectEntry>, &'static str> {
    let Some(bytes) = read_safe_bytes(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| ERR_HOST_START_FAILED)?;
    let obj = parsed.as_object().ok_or(ERR_HOST_START_FAILED)?;
    let version = obj
        .get("version")
        .and_then(json_safe_nonneg_u64)
        .ok_or(ERR_HOST_START_FAILED)?;
    if version != PROJECTS_VERSION {
        return Err(ERR_HOST_START_FAILED);
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(ERR_HOST_START_FAILED)?;
    if list.len() > MAX_PROJECTS {
        return Err(ERR_HOST_START_FAILED);
    }
    let is_windows = cfg!(windows);
    let mut projects = Vec::with_capacity(list.len());
    for item in list {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(path_str) = rec.get("path").and_then(Value::as_str) else {
            continue;
        };
        if path_str.is_empty() {
            continue;
        }
        let primary_key = path_key(path_str, is_windows);
        let mut folder_keys = Vec::new();
        if let Some(arr) = rec.get("folders").and_then(Value::as_array) {
            for f in arr {
                if let Some(s) = f.as_str()
                    && !s.is_empty()
                {
                    folder_keys.push(path_key(s, is_windows));
                }
            }
        }
        let archived = rec.get("archivedAt").is_some_and(|v| !v.is_null());
        projects.push(ProjectEntry {
            primary_key,
            folder_keys,
            archived,
        });
    }
    Ok(projects)
}

fn is_project_archived(rec: &Map<String, Value>, projects: &[ProjectEntry]) -> bool {
    if projects.is_empty() || rec.get("scratch").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let Some(project_path) = rec.get("projectPath").and_then(Value::as_str) else {
        return false;
    };
    if project_path.is_empty() {
        return false;
    }
    let is_windows = cfg!(windows);
    let path_k = path_key(project_path, is_windows);
    if let Some(owner) = rec
        .get("projectOwner")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let owner_k = path_key(owner, is_windows);
        if let Some(proj) = projects.iter().find(|p| {
            p.primary_key == owner_k
                && (p.primary_key == path_k || p.folder_keys.iter().any(|fk| fk == &path_k))
        }) {
            return proj.archived;
        }
    }
    if let Some(proj) = projects.iter().find(|p| p.primary_key == path_k) {
        return proj.archived;
    }
    if let Some(proj) = projects
        .iter()
        .find(|p| p.folder_keys.iter().any(|fk| fk == &path_k))
    {
        return proj.archived;
    }
    false
}

// ---------------------------------------------------------------------------
// Strict parsers matching TS `parseUpdateResumeFile` and `parseRunningSessionsFile`
// ---------------------------------------------------------------------------

fn parse_update_resume(bytes: &[u8]) -> Result<UpdateResumeManifest, &'static str> {
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| ERR_HOST_START_FAILED)?;
    let obj = raw.as_object().ok_or(ERR_HOST_START_FAILED)?;
    let version = obj
        .get("version")
        .and_then(json_safe_nonneg_u64)
        .ok_or(ERR_HOST_START_FAILED)?;
    if version != UPDATE_RESUME_VERSION {
        return Err(ERR_HOST_START_FAILED);
    }
    let created_at = obj
        .get("createdAt")
        .and_then(json_finite_nonneg_u64)
        .filter(|&t| t > 0)
        .ok_or(ERR_HOST_START_FAILED)?;
    let from_version = obj
        .get("fromVersion")
        .and_then(Value::as_str)
        .filter(|s| s.encode_utf16().count() <= 256)
        .ok_or(ERR_HOST_START_FAILED)?
        .to_owned();
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(ERR_HOST_START_FAILED)?;

    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, UpdateResumeSession> = HashMap::new();
    for item in list {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(session_id) = rec
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 256)
        else {
            continue;
        };
        let Some(waiting_for_user) = rec.get("waitingForUser").and_then(Value::as_bool) else {
            continue;
        };
        let waiting_background = match rec.get("waitingBackground") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => continue,
        };
        let scheduled = match rec.get("scheduled") {
            None => false,
            Some(Value::Bool(b)) => *b,
            _ => continue,
        };

        if let Some(existing) = by_id.get_mut(session_id) {
            if waiting_for_user {
                existing.waiting_for_user = true;
            }
            if waiting_background {
                existing.waiting_background = true;
            }
            if scheduled {
                existing.scheduled = true;
            }
        } else if by_id.len() < UPDATE_RESUME_MAX_SESSIONS {
            order.push(session_id.to_owned());
            by_id.insert(
                session_id.to_owned(),
                UpdateResumeSession {
                    session_id: session_id.to_owned(),
                    waiting_for_user,
                    waiting_background,
                    scheduled,
                },
            );
        }
    }

    let sessions = order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect();
    Ok(UpdateResumeManifest {
        created_at,
        from_version,
        sessions,
    })
}

fn is_fresh_update_resume(manifest: &UpdateResumeManifest, now: u64) -> bool {
    manifest.created_at <= now.saturating_add(UPDATE_RESUME_FUTURE_SKEW_MS)
        && now.saturating_sub(manifest.created_at) <= UPDATE_RESUME_MAX_AGE_MS
}

fn parse_running_sessions(bytes: &[u8]) -> Result<RunningSessionsDoc, &'static str> {
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| ERR_HOST_START_FAILED)?;
    let obj = raw.as_object().ok_or(ERR_HOST_START_FAILED)?;
    let version = obj
        .get("version")
        .and_then(json_safe_nonneg_u64)
        .ok_or(ERR_HOST_START_FAILED)?;
    if version != RUNNING_SESSIONS_VERSION {
        return Err(ERR_HOST_START_FAILED);
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(ERR_HOST_START_FAILED)?;
    let updated_at = obj
        .get("updatedAt")
        .and_then(json_finite_nonneg_u64)
        .unwrap_or(0);
    let graceful_shutdown = obj.get("gracefulShutdown").and_then(Value::as_bool) == Some(true);

    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, RunningSessionSnapshot> = HashMap::new();

    for item in list {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(session_id) = rec
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 256)
        else {
            continue;
        };
        let Some(waiting_for_user) = rec.get("waitingForUser").and_then(Value::as_bool) else {
            continue;
        };
        let waiting_background =
            rec.get("waitingBackground").and_then(Value::as_bool) == Some(true);
        let scheduled = rec.get("scheduled").and_then(Value::as_bool) == Some(true);

        if let Some(existing) = by_id.get_mut(session_id) {
            if waiting_for_user {
                existing.waiting_for_user = true;
            }
            if waiting_background {
                existing.waiting_background = true;
            }
            if scheduled {
                existing.scheduled = true;
            }
        } else {
            if by_id.len() >= RUNNING_SESSIONS_MAX {
                return Err(ERR_HOST_START_FAILED);
            }
            let message = parse_held_message(rec.get("message"));
            let took = rec.get("took").and_then(Value::as_array).map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            });
            let unread = parse_held_items(rec.get("unread"));
            let channel_message = rec
                .get("channelMessage")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let starting = parse_starting_record(rec.get("starting"), session_id);

            order.push(session_id.to_owned());
            by_id.insert(
                session_id.to_owned(),
                RunningSessionSnapshot {
                    session_id: session_id.to_owned(),
                    waiting_for_user,
                    waiting_background,
                    scheduled,
                    message,
                    took,
                    unread,
                    channel_message,
                    starting,
                },
            );
        }
    }

    let sessions = order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect();
    Ok(RunningSessionsDoc {
        updated_at,
        graceful_shutdown,
        sessions,
    })
}

fn parse_held_items(value: Option<&Value>) -> Vec<HeldItem> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let Some(entry_id) = rec.get("entryId").and_then(Value::as_str) else {
            continue;
        };
        let Some(item) = parse_queued_item(rec.get("item")) else {
            continue;
        };
        out.push(HeldItem {
            item,
            entry_id: entry_id.to_owned(),
        });
    }
    out
}

fn parse_held_message(value: Option<&Value>) -> Option<HeldMessage> {
    let rec = value?.as_object()?;
    let entry_id = rec.get("entryId")?.as_str()?;
    let item = parse_queued_item(rec.get("item"))?;
    let giving = rec.get("giving").and_then(Value::as_bool) == Some(true);
    let bot_turn = rec.get("botTurn").and_then(Value::as_bool) == Some(true);
    let batch = parse_held_items(rec.get("batch"));
    Some(HeldMessage {
        item,
        entry_id: entry_id.to_owned(),
        giving,
        bot_turn,
        batch,
    })
}

fn parse_queued_item(value: Option<&Value>) -> Option<Map<String, Value>> {
    let obj = value?.as_object()?;
    obj.get("id")?.as_str()?;
    json_finite_nonneg_u64(obj.get("at")?)?;
    if !is_message_content(obj.get("content")?) {
        return None;
    }
    // Never restore a Bot-originated item whose grant level is missing or invalid.
    if let Some(from_val) = obj.get("from").filter(|v| !v.is_null())
        && let Some(from_obj) = from_val.as_object()
        && let Some(bot_val) = from_obj.get("bot")
        && !is_valid_from_bot(from_obj, bot_val)
    {
        return None;
    }
    Some(obj.clone())
}

fn is_valid_from_bot(from_obj: &Map<String, Value>, bot_val: &Value) -> bool {
    if from_obj.get("sessionId").and_then(Value::as_str).is_none()
        || from_obj.get("title").and_then(Value::as_str).is_none()
    {
        return false;
    }
    let Some(bot) = bot_val.as_object() else {
        return false;
    };
    let id_ok = bot
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let name_ok = bot.get("name").and_then(Value::as_str).is_some();
    let level_ok = matches!(
        bot.get("level").and_then(Value::as_str),
        Some("read" | "write" | "commands" | "full")
    );
    id_ok && name_ok && level_ok
}

fn is_message_content(value: &Value) -> bool {
    let Some(arr) = value.as_array() else {
        return false;
    };
    arr.iter().all(|part| {
        let Some(obj) = part.as_object() else {
            return false;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("text") => obj.get("text").and_then(Value::as_str).is_some(),
            Some("ref") => obj.get("ref").and_then(Value::as_object).is_some(),
            _ => false,
        }
    })
}

fn parse_starting_record(value: Option<&Value>, expected_id: &str) -> Option<Map<String, Value>> {
    let rec = value?.as_object()?;
    let id = rec.get("id")?.as_str()?;
    if id != expected_id || id.is_empty() || id.encode_utf16().count() > 256 {
        return None;
    }
    let agent_id = rec.get("agentId")?.as_str()?;
    if !is_agent_id(agent_id) {
        return None;
    }
    rec.get("acpSessionId")?.as_str()?;
    rec.get("projectPath")?.as_str()?;
    match rec.get("title")? {
        Value::Null | Value::String(_) => {}
        _ => return None,
    }
    json_safe_nonneg_u64(rec.get("createdAt")?)?;
    json_safe_nonneg_u64(rec.get("updatedAt")?)?;
    match rec.get("lastViewedAt")? {
        Value::Null => {}
        v => {
            json_safe_nonneg_u64(v)?;
        }
    }
    match rec.get("parentId")? {
        Value::Null | Value::String(_) => {}
        _ => return None,
    }
    let origin = rec.get("origin")?.as_str()?;
    if !matches!(
        origin,
        "user" | "subagent" | "routine" | "task" | "bot_main" | "bot_work"
    ) {
        return None;
    }
    match rec.get("description")? {
        Value::Null | Value::String(_) => {}
        _ => return None,
    }
    match rec.get("branch")? {
        Value::Null | Value::String(_) => {}
        _ => return None,
    }
    Some(rec.clone())
}

fn is_resume_item(item: &Map<String, Value>) -> bool {
    item.get("from")
        .and_then(Value::as_object)
        .and_then(|f| f.get("event"))
        .and_then(Value::as_object)
        .and_then(|e| e.get("kind"))
        .and_then(Value::as_str)
        == Some("resumed")
}

fn is_report_item(item: &Map<String, Value>) -> bool {
    item.get("from")
        .and_then(Value::as_object)
        .and_then(|f| f.get("ended"))
        .is_some_and(|v| !v.is_null())
}

fn has_channel_message(item: &Map<String, Value>) -> bool {
    item.get("from")
        .and_then(Value::as_object)
        .and_then(|f| f.get("channelMessage"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

fn json_safe_nonneg_u64(val: &Value) -> Option<u64> {
    if let Some(u) = val.as_u64() {
        return (u <= MAX_SAFE_INT as u64).then_some(u);
    }
    let f = val.as_f64()?;
    if !f.is_finite() || f < 0.0 || f.fract() != 0.0 || f > (MAX_SAFE_INT as f64) {
        return None;
    }
    Some(f as u64)
}

fn json_finite_nonneg_u64(val: &Value) -> Option<u64> {
    if let Some(u) = val.as_u64() {
        return (u <= MAX_SAFE_INT as u64).then_some(u);
    }
    let f = val.as_f64()?;
    if !f.is_finite() || f < 0.0 || f > (MAX_SAFE_INT as f64) {
        return None;
    }
    Some(f.trunc() as u64)
}
