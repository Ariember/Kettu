//! Read-only history replay for saved idle sessions from `<profile>/state/sessions.json`
//! and `<profile>/state/threads.db`.
//!
//! Matches the wire contract produced by `native/desktop/preview/live-client.ts`,
//! `replica.ts`, and `protocol.ts` and consumed by `native/desktop/src/host.rs`.
//! Returns distinct static error codes for invalid arguments, restricted paths,
//! missing or invalid local data, stale unreconciled state, restricted sessions,
//! unsupported history entries, and oversized snapshots.

pub mod live;
mod metadata;
mod plan;
pub(super) mod review;
#[cfg(test)]
mod tests;

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::files::redact_log_text;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path};
use std::time::Duration;

use super::entries::read_column;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub(super) const ERR_INVALID_REQUEST: &str = "invalid_request";
pub(super) const ERR_RESTRICTED_PATH: &str = "restricted_path";
pub(super) const ERR_NOT_FOUND: &str = "not_found";
pub(super) const ERR_INVALID_DATA: &str = "invalid_data";
pub(super) const ERR_STALE_STATE: &str = "stale_state";
pub(super) const ERR_OPERATION_RESTRICTED: &str = "operation_restricted";
pub(super) const ERR_UNSUPPORTED: &str = "unsupported_history";
pub(super) const ERR_SNAPSHOT_FAILED: &str = "snapshot_failed";

const WIRE_VERSION: u8 = 1;
const MAX_SESSION_INDEX: usize = 10_000;
const MAX_ENTRY_ID_UNITS: usize = 256;
const MAX_SESSIONS_JSON_BYTES: u64 = 64 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WIRE_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_REPLAY_ROWS: usize = 50_000;
const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;

const PAGE_ENTRIES: i64 = 60;
const PAGE_LIMIT: i64 = 500;

const DIFF_MAX_LINES: usize = 20_000;
const DIFF_MAX_MYERS_D: usize = 1_500;
const PATCH_PREVIEW_MAX_LINES: usize = 300;
const PATCH_PREVIEW_MAX_UNITS: isize = 32 * 1024;
const NO_NEWLINE_MARKER: &str = "\\ No newline at end of file";

const MAX_MESSAGE_IMAGES: usize = 24;
const MAX_MEDIA_PATH_UNITS: usize = 4_096;
const MAX_THUMB_DATA_URL_UNITS: usize = 32_768;

const CACHE_NOTICE_MIN_TOKENS: u64 = 20_000;
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;

const CODEX_COLLABORATION_OPTION_ID: &str = "collaboration_mode";
const KETTU_SERVER: &str = "kettu";
const GATEWAY_TOOL_NAME: &str = "call_kettu_tool";
pub(super) const SPEED_BASIS: &str = "overall";

const FULL_ACCESS_MODES: &[&str] = &[
    "bypassPermissions",
    "fullAccess",
    "agent-full-access",
    "danger-full-access",
    "dangerously-skip-permissions",
    "yolo",
    "full-access",
];

const MEDIA_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
    "image/x-icon",
    "image/svg+xml",
    "audio/mpeg",
    "audio/wav",
    "audio/mp4",
    "audio/aac",
    "audio/ogg",
    "audio/flac",
    "audio/webm",
    "video/mp4",
    "video/quicktime",
    "video/webm",
    "video/x-matroska",
    "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
];

/// Replay result carrying complete GPUI wire frames together with the next older-page
/// cursor (`pos` of the earliest loaded row when older entries remain in `threads.db`).
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryReplay {
    pub frames: Vec<Value>,
    pub older: Option<u64>,
}

/// Replays the initial read-only history page for a saved idle session.
///
/// Returns complete wire frame(s) (`op: "thread"`, plus `op: "side"` when applicable)
/// including the validated nonzero `epoch` and `from: 0`. Returns distinct static error
/// codes when arguments, paths, local data, state freshness, or history support fail checks.
pub fn open(
    profile: &Path,
    id: usize,
    epoch: u64,
    session: &str,
) -> Result<Vec<Value>, &'static str> {
    open_with_cursor(profile, id, epoch, session).map(|replay| replay.frames)
}

/// Replays an older history page strictly below `before` and emits a full `from: 0`
/// `op: "thread"` frame prepending the older page ahead of `[before..end)`.
///
/// Matches `ReplicaManager::loadOlderPage` so GPUI preserves its scroll anchor.
pub fn page(
    profile: &Path,
    id: usize,
    epoch: u64,
    session: &str,
    before: u64,
) -> Result<Vec<Value>, &'static str> {
    page_with_cursor(profile, id, epoch, session, before).map(|replay| replay.frames)
}

/// Cursor-aware variant of [`open`] returning both wire frames and `older: Option<u64>`
/// so a broker can drive subsequent `Request::Page` calls (which carry no cursor on the wire).
pub fn open_with_cursor(
    profile: &Path,
    id: usize,
    epoch: u64,
    session: &str,
) -> Result<HistoryReplay, &'static str> {
    replay_impl(profile, id, epoch, session, None, None)
}

/// Cursor-aware variant of [`page`] returning both wire frames and the updated `older` cursor.
pub fn page_with_cursor(
    profile: &Path,
    id: usize,
    epoch: u64,
    session: &str,
    before: u64,
) -> Result<HistoryReplay, &'static str> {
    if before == 0 || before > i64::MAX as u64 {
        return Err(ERR_INVALID_REQUEST);
    }
    replay_impl(profile, id, epoch, session, Some(before as i64), None)
}

fn replay_impl(
    profile: &Path,
    id: usize,
    epoch: u64,
    session: &str,
    page_before: Option<i64>,
    live_start: Option<i64>,
) -> Result<HistoryReplay, &'static str> {
    let epoch_u32 = validate_request_args(profile, id, epoch, session)?;
    check_host_pending_state(profile, session)?;

    let state_dir = profile.join("state");
    ensure_safe_dir(&state_dir)?;
    let sessions_path = state_dir.join("sessions.json");
    let threads_path = state_dir.join("threads.db");
    let blobs_dir = state_dir.join("blobs");

    let mut index = read_session_index(profile, &sessions_path, session, live_start.is_some())?;

    // Truly empty unstarted local sessions (`acpSessionId == ""`, no replica import)
    // can open directly without booting an agent once verified empty on disk.
    if index.record.is_unstarted_local
        && live_start.is_none()
        && let Some(stored_session) = empty_local_thread(&threads_path, session, &index.record)?
    {
        if page_before.is_some() {
            return Err(ERR_INVALID_REQUEST);
        }
        if has_waiting_workflow_suggestions(profile, session)? {
            return Err(ERR_STALE_STATE);
        }
        let record = &index.record;
        let info = build_host_info(
            record,
            &stored_session,
            None,
            true,
            &[],
            &index.plan_children,
        )?;
        let (wire_queue, queue_paused) = metadata::map_session_queue(&record.queue)?;
        let wire_pending_inter_session = metadata::map_pending_inter_session(
            &record.pending_inter_session,
            &index.session_titles,
        )?;
        let mut thread_obj = Map::new();
        thread_obj.insert("v".to_owned(), Value::from(WIRE_VERSION));
        thread_obj.insert("op".to_owned(), Value::String("thread".to_owned()));
        thread_obj.insert("id".to_owned(), Value::from(id));
        thread_obj.insert("epoch".to_owned(), Value::from(epoch_u32));
        thread_obj.insert("from".to_owned(), Value::from(0usize));
        thread_obj.insert("messages".to_owned(), Value::Array(Vec::new()));
        thread_obj.insert("info".to_owned(), info);
        thread_obj.insert("running".to_owned(), Value::Bool(false));
        thread_obj.insert("more".to_owned(), Value::Bool(false));
        thread_obj.insert("queue".to_owned(), Value::Array(wire_queue));
        thread_obj.insert("paused".to_owned(), Value::Bool(queue_paused));
        if !wire_pending_inter_session.is_empty() {
            thread_obj.insert(
                "pendingInterSession".to_owned(),
                Value::Array(wire_pending_inter_session),
            );
        }
        let thread_frame = Value::Object(thread_obj);
        verify_frame_size(&thread_frame)?;
        let mut frames = Vec::with_capacity(2);
        frames.push(thread_frame);
        if record.origin == "user" {
            let chat =
                metadata::project_side_chat(stored_session.side_chat.as_ref(), &record.agent_id);
            if metadata::has_persisted_side_chat(&chat) {
                let side_frame = json!({
                    "v": WIRE_VERSION,
                    "op": "side",
                    "id": id,
                    "epoch": epoch_u32,
                    "chat": chat,
                });
                verify_frame_size(&side_frame)?;
                frames.push(side_frame);
            }
        }
        return Ok(HistoryReplay {
            frames,
            older: None,
        });
    }

    let conn = open_threads_readonly(&threads_path)?;
    let schema = inspect_threads_schema(&conn)?;
    let header = read_thread_header(&conn, session)?;

    // Head must exactly match the current session record.
    if header.agent_id != index.record.agent_id
        || header.acp_session_id != index.record.acp_session_id
    {
        return Err(ERR_STALE_STATE);
    }

    let stored_session = parse_stored_session(&header.session_json)?;

    if live_start.is_some_and(|end| end < 0 || end > header.next_pos) {
        return Err(ERR_INVALID_REQUEST);
    }
    let loaded = read_entries_window(
        &conn,
        &schema,
        &blobs_dir,
        session,
        header.next_pos,
        page_before,
        live_start,
    )?;

    if live_start.is_none()
        && !index.record.worktree_removed_branch
        && page_before.is_none()
        && is_empty_stored_thread(
            &index.record,
            &loaded.entries,
            loaded.from,
            loaded.older,
            loaded.set_aside_count,
        )
    {
        return Err(ERR_STALE_STATE);
    }

    if live_start.is_none()
        && index.record.needs_codex_title_check
        && let Some(recovered) =
            metadata::recoverable_codex_fallback_title(&index.record.agent_id, &loaded.entries)
    {
        index.record.effective_title = Some(recovered);
    }
    let record = &index.record;

    // Expand legacy #156 inline tool artifact links into tool + artifact entries.
    let mut expanded_entries = Vec::with_capacity(loaded.entries.len());
    for entry in &loaded.entries {
        expanded_entries.extend(review::split_legacy_tool_artifact_link(entry));
    }

    let (messages, final_plan, plan_current) = map_thread_entries(
        session,
        &expanded_entries,
        loaded.earlier_plan.as_ref(),
        &index.children,
    )?;

    let info = build_host_info(
        record,
        &stored_session,
        final_plan.as_ref(),
        plan_current,
        &expanded_entries,
        &index.plan_children,
    )?;

    let (wire_queue, queue_paused) = metadata::map_session_queue(&record.queue)?;
    let wire_pending_inter_session =
        metadata::map_pending_inter_session(&record.pending_inter_session, &index.session_titles)?;

    let more = loaded.older.is_some();
    let mut thread_obj = Map::new();
    thread_obj.insert("v".to_owned(), Value::from(WIRE_VERSION));
    thread_obj.insert("op".to_owned(), Value::String("thread".to_owned()));
    thread_obj.insert("id".to_owned(), Value::from(id));
    thread_obj.insert("epoch".to_owned(), Value::from(epoch_u32));
    thread_obj.insert("from".to_owned(), Value::from(0usize));
    thread_obj.insert("messages".to_owned(), Value::Array(messages));
    thread_obj.insert("info".to_owned(), info);
    thread_obj.insert("running".to_owned(), Value::Bool(false));
    thread_obj.insert("more".to_owned(), Value::Bool(more));
    thread_obj.insert("queue".to_owned(), Value::Array(wire_queue));
    thread_obj.insert("paused".to_owned(), Value::Bool(queue_paused));
    if !wire_pending_inter_session.is_empty() {
        thread_obj.insert(
            "pendingInterSession".to_owned(),
            Value::Array(wire_pending_inter_session),
        );
    }
    let has_messages = thread_obj
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|m| !m.is_empty());
    let thread_frame = Value::Object(thread_obj);

    verify_frame_size(&thread_frame)?;

    let mut frames = Vec::with_capacity(2);
    frames.push(thread_frame);

    // Match ReplicaManager::flushSlot + SideChannel::changed: emit an initial `side`
    // frame on Open (never on Page) for non-empty user sessions or sessions with saved side chat.
    if page_before.is_none() && record.origin == "user" {
        let chat = metadata::project_side_chat(stored_session.side_chat.as_ref(), &record.agent_id);
        if has_messages || metadata::has_persisted_side_chat(&chat) {
            let side_frame = json!({
                "v": WIRE_VERSION,
                "op": "side",
                "id": id,
                "epoch": epoch_u32,
                "chat": chat,
            });
            verify_frame_size(&side_frame)?;
            frames.push(side_frame);
        }
    }

    let older = match loaded.older {
        Some(pos) if pos >= 0 => Some(pos as u64),
        Some(_) => return Err(ERR_INVALID_DATA),
        None => None,
    };

    Ok(HistoryReplay { frames, older })
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn ensure_safe_dir(path: &Path) -> Result<(), &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Err(ERR_NOT_FOUND),
        Err(_) => return Err(ERR_RESTRICTED_PATH),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(ERR_RESTRICTED_PATH);
    }
    Ok(())
}

fn probe_optional_regular_json(path: &Path, max_bytes: u64) -> Result<Option<Value>, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(ERR_RESTRICTED_PATH);
            }
            if meta.len() > max_bytes {
                return Err(ERR_INVALID_DATA);
            }
            let bytes = fs::read(path).map_err(|_| ERR_INVALID_DATA)?;
            let parsed = serde_json::from_slice(&bytes).map_err(|_| ERR_INVALID_DATA)?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(ERR_RESTRICTED_PATH),
    }
}

fn check_absent_path(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(ERR_STALE_STATE),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ERR_RESTRICTED_PATH),
    }
}

fn check_host_pending_state(profile: &Path, session: &str) -> Result<(), &'static str> {
    // Pending update-resume, project move, or unreadable sidecars require reconciliation first.
    check_absent_path(&profile.join("update-resume.json"))?;
    let state = profile.join("state");
    check_absent_path(&state.join("project-move"))?;
    check_absent_path(&state.join("project-move-request.json"))?;
    check_absent_path(&state.join("sessions-unreadable.json"))?;

    if let Some(running) =
        probe_optional_regular_json(&state.join("running-sessions.json"), MAX_AUX_JSON_BYTES)?
    {
        let obj = running.as_object().ok_or(ERR_INVALID_DATA)?;
        if json_safe_nonneg_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(1) {
            return Err(ERR_INVALID_DATA);
        }
        let sessions = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or(ERR_INVALID_DATA)?;
        if !sessions.is_empty() {
            return Err(ERR_STALE_STATE);
        }
    }

    if let Some(fq) =
        probe_optional_regular_json(&state.join("folder-questions.json"), MAX_AUX_JSON_BYTES)?
    {
        let obj = fq.as_object().ok_or(ERR_INVALID_DATA)?;
        if json_safe_nonneg_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(1) {
            return Err(ERR_INVALID_DATA);
        }
        let sessions = obj
            .get("sessions")
            .and_then(Value::as_object)
            .ok_or(ERR_INVALID_DATA)?;
        if sessions.contains_key(session) {
            return Err(ERR_STALE_STATE);
        }
    }

    Ok(())
}

fn has_waiting_workflow_suggestions(profile: &Path, session: &str) -> Result<bool, &'static str> {
    let path = profile.join("state").join("workflow-suggestions.json");
    let Some(raw) = probe_optional_regular_json(&path, MAX_AUX_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = raw.as_object().ok_or(ERR_INVALID_DATA)?;
    if json_safe_nonneg_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(1) {
        return Err(ERR_INVALID_DATA);
    }
    let suggestions = obj
        .get("suggestions")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    let waiting = suggestions.iter().any(|item| {
        item.as_object().is_some_and(|so| {
            so.get("sessionId").and_then(Value::as_str) == Some(session)
                && so.get("status").and_then(Value::as_str) == Some("waiting")
        })
    });
    Ok(waiting)
}

fn lookup_routine_name(profile: &Path, routine_id: &str) -> Result<Option<String>, &'static str> {
    let path = profile.join("state").join("routines.json");
    let Some(raw) = probe_optional_regular_json(&path, MAX_AUX_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or(ERR_INVALID_DATA)?;
    if json_safe_nonneg_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(1) {
        return Err(ERR_INVALID_DATA);
    }
    let routines = obj
        .get("routines")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    for item in routines {
        let Some(ro) = item.as_object() else {
            continue;
        };
        if ro.get("id").and_then(Value::as_str) == Some(routine_id) {
            let name = ro
                .get("name")
                .and_then(Value::as_str)
                .map(trim_js)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            return Ok(name);
        }
    }
    Ok(None)
}

fn is_owning_project_archived(
    profile: &Path,
    project_path: &str,
    project_owner: Option<&str>,
    is_scratch: bool,
) -> Result<bool, &'static str> {
    if is_scratch {
        return Ok(false);
    }
    let path = profile.join("state").join("projects.json");
    let Some(raw) = probe_optional_regular_json(&path, MAX_AUX_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = raw.as_object().ok_or(ERR_INVALID_DATA)?;
    if json_safe_nonneg_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(1) {
        return Err(ERR_INVALID_DATA);
    }
    let projects = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    let target = project_owner.unwrap_or(project_path);
    let target_key = normalize_path_key_null_project(target);
    for proj in projects {
        let Some(po) = proj.as_object() else {
            continue;
        };
        let Some(pp) = po.get("path").and_then(Value::as_str) else {
            continue;
        };
        if normalize_path_key_null_project(pp) == target_key {
            return Ok(po.get("archivedAt").is_some_and(|v| !v.is_null()));
        }
    }
    Ok(false)
}

fn empty_local_thread(
    threads_path: &Path,
    session_id: &str,
    record: &SessionRecordInfo,
) -> Result<Option<ParsedStoredSession>, &'static str> {
    match fs::symlink_metadata(threads_path) {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(Some(ParsedStoredSession::empty()));
        }
        Err(_) => return Err(ERR_RESTRICTED_PATH),
    }

    let conn = open_threads_readonly(threads_path)?;
    let schema = inspect_threads_schema(&conn)?;

    // The first turn can be cancelled or rewound before the agent supplies an upstream id.
    // In that case replay the persisted messages, including their attachments.
    let mut stored = ParsedStoredSession::empty();
    let header_row: Option<(String, String, String, i64)> = conn
        .query_row(
            "SELECT agent_id, acp_session_id, session_json, next_pos \
             FROM threads WHERE session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|_| ERR_INVALID_DATA)?;
    if let Some((agent_id, acp_session_id, session_json, next_pos)) = header_row {
        if agent_id != record.agent_id || !acp_session_id.is_empty() {
            return Err(ERR_STALE_STATE);
        }
        if next_pos < 0 {
            return Err(ERR_INVALID_DATA);
        }
        if next_pos > 0 {
            let last: Option<i64> = conn
                .query_row(
                    "SELECT max(pos) FROM entries WHERE session_id = ?1",
                    [session_id],
                    |row| row.get(0),
                )
                .map_err(|_| ERR_INVALID_DATA)?;
            if last == Some(next_pos - 1) {
                return Ok(None);
            }
            if record.rewound && schema.has_set_aside {
                let last_aside: Option<i64> = conn
                    .query_row(
                        "SELECT max(pos) FROM set_aside WHERE session_id = ?1",
                        [session_id],
                        |row| row.get(0),
                    )
                    .map_err(|_| ERR_INVALID_DATA)?;
                let highest = match (last, last_aside) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                if highest == Some(next_pos - 1) {
                    return Ok(None);
                }
            }
            return Err(ERR_INVALID_DATA);
        }
        stored = parse_stored_session(&session_json)?;
    }

    // Never invent empty if any entry or set_aside row exists for this session.
    let has_entry: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM entries WHERE session_id = ?1 LIMIT 1",
            [session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| ERR_INVALID_DATA)?;
    if has_entry.is_some() {
        return Err(ERR_INVALID_DATA);
    }
    if schema.has_set_aside {
        let has_aside: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM set_aside WHERE session_id = ?1 LIMIT 1",
                [session_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| ERR_INVALID_DATA)?;
        if has_aside.is_some() {
            return Err(ERR_INVALID_DATA);
        }
    }

    Ok(Some(stored))
}

fn validate_request_args(
    profile: &Path,
    id: usize,
    epoch: u64,
    session: &str,
) -> Result<u32, &'static str> {
    if id > MAX_SESSION_INDEX || epoch == 0 || epoch > u32::MAX as u64 {
        return Err(ERR_INVALID_REQUEST);
    }
    if parse_entry_id(session).is_none() {
        return Err(ERR_INVALID_REQUEST);
    }
    if profile.as_os_str().is_empty() || profile.to_string_lossy().contains('\0') {
        return Err(ERR_INVALID_REQUEST);
    }
    for comp in profile.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ERR_RESTRICTED_PATH);
        }
    }
    ensure_safe_dir(profile)?;
    Ok(epoch as u32)
}

fn verify_frame_size(frame: &Value) -> Result<(), &'static str> {
    let serialized = serde_json::to_vec(frame).map_err(|_| ERR_SNAPSHOT_FAILED)?;
    if serialized.len() + 1 > MAX_WIRE_FRAME_BYTES {
        return Err(ERR_SNAPSHOT_FAILED);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// JavaScript string, Unicode, identifier, and agent helpers
// ---------------------------------------------------------------------------

pub(super) fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

pub(super) fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

pub(super) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

fn parse_entry_id(value: &str) -> Option<&str> {
    if utf16_len(value) <= MAX_ENTRY_ID_UNITS
        && !trim_js(value).is_empty()
        && !value.chars().any(char::is_control)
    {
        Some(value)
    } else {
        None
    }
}

pub(super) fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn message_anchor(session_id: &str, entry_id: &str) -> String {
    let payload = serde_json::to_string(&(session_id, entry_id))
        .expect("serializing string tuple cannot fail");
    let digest = Sha256::digest(payload.as_bytes());
    hex_lower(&digest[..])
}

pub fn is_full_access_mode(value: &str, agent_id: &str) -> bool {
    if harness_of(agent_id) == "kimi" {
        if value == "auto" {
            return true;
        }
        if value == "yolo" {
            return false;
        }
    }
    FULL_ACCESS_MODES.contains(&value)
}

fn mode_look(value: &str, agent_id: &str) -> &'static str {
    if is_full_access_mode(value, agent_id) {
        return "full";
    }
    if value == "yolo" && harness_of(agent_id) == "kimi" {
        return "auto";
    }
    match value {
        "ask" | "default" | "read-only" => "asks",
        "workspace-write" | "acceptEdits" | "accept-edits" => "edits",
        "plan" => "plan",
        "auto" | "agent" => "auto",
        "danger-full-access-ask" | "full-access" => "full",
        _ => "asks",
    }
}

pub(super) fn json_safe_nonneg_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return (0..=MAX_SAFE_INT).contains(&n).then_some(n);
    }
    if let Some(u) = value.as_u64() {
        return (u <= MAX_SAFE_INT as u64).then_some(u as i64);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f >= 0.0 && f <= MAX_SAFE_INT as f64 && f.fract() == 0.0 {
            return Some(f as i64);
        }
    }
    None
}

pub(super) fn json_safe_pos_i64(value: &Value) -> Option<i64> {
    json_safe_nonneg_i64(value).filter(|&n| n > 0)
}

pub(super) fn json_finite_nonneg_f64(value: &Value) -> Option<f64> {
    value.as_f64().filter(|f| f.is_finite() && *f >= 0.0)
}

pub(super) fn json_finite_pos_f64(value: &Value) -> Option<f64> {
    value.as_f64().filter(|f| f.is_finite() && *f > 0.0)
}

// ---------------------------------------------------------------------------
// sessions.json parsing and eligibility checks
// ---------------------------------------------------------------------------

struct SessionRecordInfo {
    agent_id: String,
    acp_session_id: String,
    project_path: String,
    project_owner: Option<String>,
    scratch: bool,
    title: Option<String>,
    effective_title: Option<String>,
    title_source: Option<String>,
    created_at: i64,
    updated_at: i64,
    origin: String,
    imported: bool,
    instructions_ahead: bool,
    rewound: bool,
    worktree_removed_branch: bool,
    is_unstarted_local: bool,
    needs_codex_title_check: bool,
    cache_last_request_at: Option<i64>,
    cache_ttl: Option<i64>,
    last_turn_ended_at: Option<i64>,
    last_turn_failed: bool,
    interrupted: Option<WireInterruption>,
    queue: Vec<Value>,
    pending_inter_session: Vec<Value>,
}

struct SessionIndexMatch {
    record: SessionRecordInfo,
    children: HashSet<String>,
    plan_children: HashMap<String, plan::PlanChildInfo>,
    session_titles: HashMap<String, Option<String>>,
}

struct WireInterruption {
    at: i64,
    reason: &'static str,
    waiting_for_user: bool,
    waiting_background: bool,
    from_version: Option<String>,
}

fn ensure_regular_file(path: &Path, max_bytes: Option<u64>) -> Result<(), &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Err(ERR_NOT_FOUND),
        Err(_) => return Err(ERR_RESTRICTED_PATH),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(ERR_RESTRICTED_PATH);
    }
    if let Some(limit) = max_bytes {
        if meta.len() > limit {
            return Err(ERR_INVALID_DATA);
        }
    }
    Ok(())
}

fn is_record_linkable_child(obj: &Map<String, Value>) -> bool {
    let Some(id) = obj.get("id").and_then(Value::as_str) else {
        return false;
    };
    let Some(agent_id) = obj.get("agentId").and_then(Value::as_str) else {
        return false;
    };
    let Some(origin) = obj.get("origin").and_then(Value::as_str) else {
        return false;
    };
    matches!(
        origin,
        "user" | "routine" | "task" | "bot_main" | "bot_work" | "subagent"
    ) && obj.get("prepared") != Some(&Value::Bool(true))
        && obj.get("archivedAt").is_none_or(Value::is_null)
        && obj.get("side").is_none_or(Value::is_null)
        && is_agent_id(agent_id)
        && harness_of(agent_id) != "fake-agent"
        && parse_entry_id(id).is_some()
}

fn ancestor_ids<'a>(
    start_id: &str,
    by_id: &HashMap<&'a str, &'a Map<String, Value>>,
) -> HashSet<&'a str> {
    let mut seen = HashSet::new();
    let Some((&first_key, _)) = by_id.get_key_value(start_id) else {
        return seen;
    };
    let mut cursor = Some(first_key);
    while let Some(id) = cursor {
        if !seen.insert(id) {
            break;
        }
        let Some(obj) = by_id.get(id) else {
            break;
        };
        cursor = obj.get("parentId").and_then(Value::as_str);
    }
    seen
}

fn has_archived_ancestor<'a>(
    start_id: &str,
    by_id: &HashMap<&'a str, &'a Map<String, Value>>,
) -> bool {
    ancestor_ids(start_id, by_id).into_iter().any(|id| {
        by_id
            .get(id)
            .is_some_and(|obj| obj.get("archivedAt").is_some_and(|v| !v.is_null()))
    })
}

fn read_session_index(
    profile: &Path,
    sessions_path: &Path,
    target_session: &str,
    live: bool,
) -> Result<SessionIndexMatch, &'static str> {
    ensure_regular_file(sessions_path, Some(MAX_SESSIONS_JSON_BYTES))?;
    let bytes = fs::read(sessions_path).map_err(|_| ERR_INVALID_DATA)?;
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| ERR_INVALID_DATA)?;
    let root_obj = root.as_object().ok_or(ERR_INVALID_DATA)?;
    if json_safe_nonneg_i64(root_obj.get("version").unwrap_or(&Value::Null)) != Some(1) {
        return Err(ERR_INVALID_DATA);
    }
    let sessions = root_obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;

    let mut by_id: HashMap<&str, &Map<String, Value>> = HashMap::with_capacity(sessions.len());
    let mut session_titles: HashMap<String, Option<String>> = HashMap::new();
    for item in sessions {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(item_id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if by_id.insert(item_id, obj).is_some() {
            return Err(ERR_INVALID_DATA);
        }
        let cleaned = obj
            .get("title")
            .and_then(Value::as_str)
            .and_then(metadata::sanitized_title);
        session_titles.insert(item_id.to_owned(), cleaned);
    }

    let raw = by_id.get(target_session).copied().ok_or(ERR_NOT_FOUND)?;
    if has_archived_ancestor(target_session, &by_id) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    let record = parse_and_check_session_record(profile, raw, live)?;
    if is_owning_project_archived(
        profile,
        &record.project_path,
        record.project_owner.as_deref(),
        record.scratch,
    )? {
        return Err(ERR_OPERATION_RESTRICTED);
    }

    let target_ancestors = ancestor_ids(target_session, &by_id);
    let mut children = HashSet::new();
    let mut plan_children = HashMap::new();
    for (&item_id, &obj) in &by_id {
        if item_id == target_session || target_ancestors.contains(item_id) {
            continue;
        }
        if obj.get("parentId").and_then(Value::as_str) != Some(target_session) {
            continue;
        }
        if !is_record_linkable_child(obj) {
            continue;
        }
        let child_scratch = obj.get("scratch") == Some(&Value::Bool(true));
        let Some(child_project) = obj.get("projectPath").and_then(Value::as_str) else {
            continue;
        };
        // Match SessionDirectory::canLinkParent: same scratch mode and exact host project path.
        if child_scratch != record.scratch || child_project != record.project_path {
            continue;
        }
        children.insert(item_id.to_owned());
        let child_title = obj
            .get("customTitle")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                obj.get("title")
                    .and_then(Value::as_str)
                    .and_then(metadata::sanitized_title)
            });
        let child_desc = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        plan_children.insert(
            item_id.to_owned(),
            plan::PlanChildInfo {
                id: item_id.to_owned(),
                title: child_title,
                description: child_desc,
            },
        );
    }

    Ok(SessionIndexMatch {
        record,
        children,
        plan_children,
        session_titles,
    })
}

fn is_valid_rewound_record(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.get("turns").and_then(json_safe_pos_i64).is_none() {
        return false;
    }
    if obj.get("native") == Some(&Value::Bool(true)) {
        return true;
    }
    let ok_entry_id = obj
        .get("entryId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let ok_draft = obj.get("draft").is_some_and(Value::is_array);
    let ok_used = match obj.get("used") {
        Some(Value::Null) => true,
        Some(v) => v.as_f64().is_some_and(f64::is_finite),
        None => false,
    };
    let ok_point = obj
        .get("point")
        .and_then(Value::as_object)
        .is_some_and(|p| {
            matches!(p.get("ref"), Some(Value::Null | Value::String(_)))
                && p.get("text").is_some_and(Value::is_string)
                && p.get("occurrence").and_then(json_safe_pos_i64).is_some()
        });
    ok_entry_id && ok_draft && ok_used && ok_point
}

fn parse_and_check_session_record(
    profile: &Path,
    raw: &Map<String, Value>,
    live: bool,
) -> Result<SessionRecordInfo, &'static str> {
    let _id = raw
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    let agent_id = raw
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    let acp_session_id = raw
        .get("acpSessionId")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?
        .to_owned();
    let project_path = raw
        .get("projectPath")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?
        .to_owned();
    let project_owner = raw
        .get("projectOwner")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let scratch = raw.get("scratch") == Some(&Value::Bool(true));
    let created_at = raw
        .get("createdAt")
        .and_then(json_safe_nonneg_i64)
        .ok_or(ERR_INVALID_DATA)?;
    let updated_at = raw
        .get("updatedAt")
        .and_then(json_safe_nonneg_i64)
        .ok_or(ERR_INVALID_DATA)?;

    let parent_id = match raw.get("parentId") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return Err(ERR_INVALID_DATA),
    };

    let raw_origin = raw
        .get("origin")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_DATA)?;
    if !matches!(
        raw_origin,
        "user" | "subagent" | "routine" | "task" | "bot_main" | "bot_work"
    ) {
        return Err(ERR_INVALID_DATA);
    }
    let has_task = raw
        .get("task")
        .and_then(Value::as_object)
        .is_some_and(|t| t.get("taskId").and_then(Value::as_str).is_some());
    let origin = if raw_origin == "user" && has_task {
        "task".to_owned()
    } else {
        raw_origin.to_owned()
    };

    // Prepared, hidden side, and archived sessions cannot be opened in normal thread replay.
    if raw.get("prepared") == Some(&Value::Bool(true)) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    if raw.get("side").is_some_and(|v| !v.is_null()) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    if raw.get("archivedAt").is_some_and(|v| !v.is_null()) {
        return Err(ERR_OPERATION_RESTRICTED);
    }

    // Sessions with pending takeover or active waiting decisions require reconciliation first.
    if raw.get("carry").is_some_and(|v| !v.is_null()) {
        return Err(ERR_STALE_STATE);
    }
    if raw
        .get("waitingDecisions")
        .and_then(Value::as_array)
        .is_some_and(|d| !d.is_empty())
    {
        return Err(ERR_STALE_STATE);
    }

    let queue = match raw.get("queue") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr.clone(),
        _ => return Err(ERR_INVALID_DATA),
    };
    let pending_inter_session = match raw.get("pendingInterSession") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr.clone(),
        _ => return Err(ERR_INVALID_DATA),
    };
    if metadata::pending_inter_session_takes_back(&pending_inter_session) {
        return Err(ERR_STALE_STATE);
    }

    let imported = raw.get("imported") == Some(&Value::Bool(true));
    let instructions_ahead = raw.get("instructionsAhead") == Some(&Value::Bool(true));
    let rewound = match raw.get("rewound") {
        None | Some(Value::Null) => false,
        Some(val) => {
            if !is_valid_rewound_record(val) {
                return Err(ERR_INVALID_DATA);
            }
            true
        }
    };
    let worktree_obj = raw.get("worktree").and_then(Value::as_object);
    let worktree_removed_branch = worktree_obj
        .and_then(|w| w.get("removed"))
        .and_then(Value::as_str)
        == Some("branch");

    let is_replica_import = raw
        .get("importInfo")
        .and_then(Value::as_object)
        .and_then(|info| info.get("tier"))
        .and_then(Value::as_str)
        == Some("replica");

    let interrupted =
        parse_wire_interruption(&origin, parent_id.as_deref(), raw.get("interrupted"));

    // Distinguish local sessions without an upstream id yet (`acpSessionId == ""` and no
    // replica import) from sessions that require stored replica replay.
    let is_unstarted_local = if acp_session_id.is_empty() && !is_replica_import {
        // A scheduler-owned session can be opened before the adapter emits its upstream id.
        let launching_job = live && matches!(origin.as_str(), "task" | "routine");
        if origin != "user" && !launching_job {
            return Err(ERR_UNSUPPORTED);
        }
        if imported || instructions_ahead {
            return Err(ERR_STALE_STATE);
        }
        true
    } else {
        false
    };

    // Compute exact effective title matching `SessionManager::title`, `effectiveRecordTitle`,
    // and `SessionDirectory` subagent description fallback.
    let raw_title = match raw.get("title") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return Err(ERR_INVALID_DATA),
    };
    let custom_title = raw
        .get("customTitle")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let title_source = raw
        .get("titleSource")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "agent" | "written" | "given"))
        .map(str::to_owned);
    let description = raw
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let mut needs_codex_title_check = false;
    let effective_title = if let Some(custom) = custom_title {
        Some(custom)
    } else {
        let routine_title = if origin == "routine"
            && raw_title
                .as_deref()
                .is_some_and(metadata::is_bot_routine_title)
            && let Some(routine_id) = raw
                .get("routine")
                .and_then(Value::as_object)
                .and_then(|r| r.get("routineId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            lookup_routine_name(profile, routine_id)?
        } else {
            None
        };
        if let Some(name) = routine_title {
            Some(name)
        } else {
            let cleaned = raw_title.as_deref().and_then(metadata::sanitized_title);
            if origin == "task" {
                if let Some(task) = raw.get("task").and_then(Value::as_object) {
                    let task_locked = task.get("titleLocked") == Some(&Value::Bool(true));
                    if !task_locked
                        && cleaned
                            .as_deref()
                            .is_none_or(metadata::is_workflow_step_system_prompt_title)
                    {
                        task.get("generatedTitle")
                            .and_then(Value::as_str)
                            .map(trim_js)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| metadata::workflow_step_fallback_title(task))
                    } else {
                        cleaned
                    }
                } else {
                    cleaned
                }
            } else if origin == "subagent" {
                cleaned.filter(|t| !trim_js(t).is_empty()).or_else(|| {
                    description
                        .as_deref()
                        .and_then(|d| metadata::sanitize_label(d, 160))
                })
            } else {
                if cleaned.is_none()
                    && harness_of(agent_id) == "codex"
                    && title_source.is_none()
                    && !is_unstarted_local
                {
                    // Defer to post-load check to recover a readable Codex fallback title natively.
                    needs_codex_title_check = true;
                }
                cleaned
            }
        }
    };

    let (cache_last_request_at, cache_ttl) = match raw.get("cache").and_then(Value::as_object) {
        Some(cache) => (
            cache.get("lastRequestAt").and_then(json_safe_pos_i64),
            cache.get("ttl").and_then(json_safe_pos_i64),
        ),
        None => (None, None),
    };

    let last_turn_ended_at = raw
        .get("lastTurn")
        .and_then(Value::as_object)
        .and_then(|lt| lt.get("endedAt"))
        .and_then(json_safe_pos_i64);
    let last_turn_failed = raw
        .get("lastTurn")
        .is_some_and(|last| last["reason"] == "failed");

    Ok(SessionRecordInfo {
        agent_id: agent_id.to_owned(),
        acp_session_id,
        project_path,
        project_owner,
        scratch,
        title: raw_title,
        effective_title,
        title_source,
        created_at,
        updated_at,
        origin,
        imported,
        instructions_ahead,
        rewound,
        worktree_removed_branch,
        is_unstarted_local,
        needs_codex_title_check,
        cache_last_request_at,
        cache_ttl,
        last_turn_ended_at,
        last_turn_failed,
        interrupted,
        queue,
        pending_inter_session,
    })
}

fn parse_wire_interruption(
    origin: &str,
    parent_id: Option<&str>,
    raw: Option<&Value>,
) -> Option<WireInterruption> {
    if !matches!(origin, "user" | "bot_main") || parent_id.is_some() {
        return None;
    }
    let obj = raw?.as_object()?;
    let at = obj.get("at").and_then(json_safe_nonneg_i64)?;
    let reason = match obj.get("reason").and_then(Value::as_str)? {
        "update" => "update",
        "restart" => "restart",
        "crash" => "crash",
        _ => return None,
    };
    let from_version = obj
        .get("fromVersion")
        .and_then(Value::as_str)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 32
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
        })
        .map(str::to_owned);
    Some(WireInterruption {
        at,
        reason,
        waiting_for_user: obj.get("waitingForUser") == Some(&Value::Bool(true)),
        waiting_background: obj.get("waitingBackground") == Some(&Value::Bool(true)),
        from_version,
    })
}

// ---------------------------------------------------------------------------
// Read-only threads.db queries and KTGZ / blob decoding
// ---------------------------------------------------------------------------

struct ThreadsSchema {
    has_json_zstd: bool,
    has_blob_refs: bool,
    has_blobs: bool,
    has_set_aside: bool,
}

struct ThreadHeader {
    agent_id: String,
    acp_session_id: String,
    session_json: String,
    next_pos: i64,
}

struct LoadedWindow {
    from: i64,
    older: Option<i64>,
    entries: Vec<Value>,
    earlier_plan: Option<Value>,
    set_aside_count: i64,
}

fn open_threads_readonly(threads_path: &Path) -> Result<Connection, &'static str> {
    ensure_regular_file(threads_path, None)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = threads_path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(&name) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    return Err(ERR_RESTRICTED_PATH);
                }
                if suffix == "-journal" && meta.len() > 0 {
                    return Err(ERR_STALE_STATE);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(ERR_RESTRICTED_PATH),
        }
    }
    if threads_path.to_str().is_none() {
        return Err(ERR_RESTRICTED_PATH);
    }
    let conn = super::read_database(threads_path).map_err(|_| ERR_INVALID_DATA)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| ERR_INVALID_DATA)?;
    conn.pragma_update(None, "query_only", true)
        .map_err(|_| ERR_INVALID_DATA)?;
    Ok(conn)
}

fn inspect_threads_schema(conn: &Connection) -> Result<ThreadsSchema, &'static str> {
    let mut has_threads = false;
    let mut has_entries = false;
    let mut has_blob_refs = false;
    let mut has_blobs = false;
    let mut has_set_aside = false;

    {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .map_err(|_| ERR_INVALID_DATA)?;
        let mut rows = stmt.query(params![]).map_err(|_| ERR_INVALID_DATA)?;
        while let Some(row) = rows.next().map_err(|_| ERR_INVALID_DATA)? {
            let name: String = row.get(0).map_err(|_| ERR_INVALID_DATA)?;
            match name.as_str() {
                "threads" => has_threads = true,
                "entries" => has_entries = true,
                "blob_refs" => has_blob_refs = true,
                "blobs" => has_blobs = true,
                "set_aside" => has_set_aside = true,
                _ => {}
            }
        }
    }

    if !has_threads || !has_entries {
        return Err(ERR_INVALID_DATA);
    }

    let mut has_json_zstd = false;
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(entries)")
            .map_err(|_| ERR_INVALID_DATA)?;
        let mut rows = stmt.query(params![]).map_err(|_| ERR_INVALID_DATA)?;
        while let Some(row) = rows.next().map_err(|_| ERR_INVALID_DATA)? {
            let col_name: String = row.get(1).map_err(|_| ERR_INVALID_DATA)?;
            if col_name == "json_zstd" {
                has_json_zstd = true;
            }
        }
    }

    Ok(ThreadsSchema {
        has_json_zstd,
        has_blob_refs,
        has_blobs,
        has_set_aside,
    })
}

fn read_thread_header(conn: &Connection, session_id: &str) -> Result<ThreadHeader, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT agent_id, acp_session_id, session_json, next_pos \
             FROM threads WHERE session_id = ?1",
        )
        .map_err(|_| ERR_INVALID_DATA)?;
    let mut rows = stmt.query([session_id]).map_err(|_| ERR_INVALID_DATA)?;
    let Some(row) = rows.next().map_err(|_| ERR_INVALID_DATA)? else {
        return Err(ERR_NOT_FOUND);
    };
    Ok(ThreadHeader {
        agent_id: row.get(0).map_err(|_| ERR_INVALID_DATA)?,
        acp_session_id: row.get(1).map_err(|_| ERR_INVALID_DATA)?,
        session_json: row.get(2).map_err(|_| ERR_INVALID_DATA)?,
        next_pos: row.get(3).map_err(|_| ERR_INVALID_DATA)?,
    })
}

fn query_page_floor(
    conn: &Connection,
    session_id: &str,
    bound: i64,
    offset: i64,
) -> Result<Option<i64>, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT pos FROM entries \
             WHERE session_id = ?1 AND pos < ?2 \
             ORDER BY pos DESC LIMIT 1 OFFSET ?3",
        )
        .map_err(|_| ERR_INVALID_DATA)?;
    let mut rows = stmt
        .query(params![session_id, bound, offset])
        .map_err(|_| ERR_INVALID_DATA)?;
    match rows.next().map_err(|_| ERR_INVALID_DATA)? {
        Some(row) => row.get(0).map_err(|_| ERR_INVALID_DATA),
        None => Ok(None),
    }
}

fn compute_page_start(
    conn: &Connection,
    session_id: &str,
    bound: i64,
) -> Result<Option<i64>, &'static str> {
    let floor_offset = PAGE_LIMIT - 1;
    let (min_turn, max_pos): (Option<i64>, Option<i64>) = {
        let mut stmt = conn
            .prepare(
                "SELECT MIN(turn), MAX(pos) FROM ( \
                   SELECT turn, pos FROM entries \
                   WHERE session_id = ?1 AND pos < ?2 \
                   ORDER BY pos DESC LIMIT ?3 \
                 )",
            )
            .map_err(|_| ERR_INVALID_DATA)?;
        stmt.query_row(params![session_id, bound, PAGE_ENTRIES], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|_| ERR_INVALID_DATA)?
    };
    let (Some(mut from), Some(last)) = (min_turn, max_pos) else {
        return Ok(None);
    };
    if last.saturating_sub(from) > floor_offset {
        if let Some(floor) = query_page_floor(conn, session_id, bound, floor_offset)? {
            if floor > from {
                from = floor;
            }
        }
    }
    Ok(Some(from))
}

fn has_entries_before(
    conn: &Connection,
    session_id: &str,
    before_pos: i64,
) -> Result<bool, &'static str> {
    let mut stmt = conn
        .prepare("SELECT 1 FROM entries WHERE session_id = ?1 AND pos < ?2 LIMIT 1")
        .map_err(|_| ERR_INVALID_DATA)?;
    let mut rows = stmt
        .query(params![session_id, before_pos])
        .map_err(|_| ERR_INVALID_DATA)?;
    Ok(rows.next().map_err(|_| ERR_INVALID_DATA)?.is_some())
}

fn read_entries_window(
    conn: &Connection,
    schema: &ThreadsSchema,
    blobs_dir: &Path,
    session_id: &str,
    next_pos: i64,
    page_before: Option<i64>,
    live_start: Option<i64>,
) -> Result<LoadedWindow, &'static str> {
    if let Some(before) = page_before {
        if before > next_pos {
            return Err(ERR_INVALID_REQUEST);
        }
    }
    let upper = live_start.unwrap_or(i64::MAX);
    let query_bound = page_before.unwrap_or(upper);
    let computed_from = compute_page_start(conn, session_id, query_bound)?;

    let from = match computed_from {
        Some(start) => start,
        None => match page_before {
            // No rows strictly below `before`; keep the existing loaded suffix `[before..end)`.
            Some(before) => before,
            None => next_pos,
        },
    };

    let older = if has_entries_before(conn, session_id, from)? {
        Some(from)
    } else {
        None
    };

    // Live turns keep a newer in-memory suffix. Never settle or duplicate it
    // when a window reattaches or asks for an earlier page.
    let entries = read_decoded_entries(conn, schema, blobs_dir, session_id, from, upper)?;

    let earlier_plan = read_earlier_plan(conn, schema, blobs_dir, session_id, from)?;

    let set_aside_count = if schema.has_set_aside && entries.is_empty() && older.is_none() {
        let mut stmt = conn
            .prepare("SELECT COUNT(*) FROM set_aside WHERE session_id = ?1")
            .map_err(|_| ERR_INVALID_DATA)?;
        stmt.query_row([session_id], |row| row.get::<_, i64>(0))
            .map_err(|_| ERR_INVALID_DATA)?
    } else {
        0
    };

    Ok(LoadedWindow {
        from,
        older,
        entries,
        earlier_plan,
        set_aside_count,
    })
}

fn read_decoded_entries(
    conn: &Connection,
    schema: &ThreadsSchema,
    blobs_dir: &Path,
    session_id: &str,
    from: i64,
    before: i64,
) -> Result<Vec<Value>, &'static str> {
    let sql = if schema.has_json_zstd {
        "SELECT json, json_zstd FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 AND pos < ?3 ORDER BY pos ASC"
    } else {
        "SELECT json FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 AND pos < ?3 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| ERR_INVALID_DATA)?;
    let mut rows = stmt
        .query(params![session_id, from, before])
        .map_err(|_| ERR_INVALID_DATA)?;
    let mut entries = Vec::new();
    let mut decoded_bytes = 0usize;

    while let Some(row) = rows.next().map_err(|_| ERR_INVALID_DATA)? {
        if entries.len() >= MAX_REPLAY_ROWS {
            return Err(ERR_SNAPSHOT_FAILED);
        }
        let decoded = read_column(row, 0, schema.has_json_zstd).map_err(|_| ERR_INVALID_DATA)?;
        decoded_bytes = decoded_bytes.saturating_add(decoded.len());
        if decoded_bytes > MAX_WIRE_FRAME_BYTES * 2 {
            return Err(ERR_SNAPSHOT_FAILED);
        }
        let mut parsed: Value = serde_json::from_str(&decoded).map_err(|_| ERR_INVALID_DATA)?;
        if decoded.contains("\"blob\"") {
            resolve_entry_image_blob_refs(conn, schema, blobs_dir, session_id, &mut parsed)?;
        }
        entries.push(parsed);
    }

    Ok(entries)
}

fn read_earlier_plan(
    conn: &Connection,
    schema: &ThreadsSchema,
    blobs_dir: &Path,
    session_id: &str,
    from: i64,
) -> Result<Option<Value>, &'static str> {
    let sql = if schema.has_json_zstd {
        "SELECT pos, json, json_zstd FROM entries \
         WHERE session_id = ?1 AND kind = 'plan' ORDER BY pos DESC LIMIT 1"
    } else {
        "SELECT pos, json FROM entries \
         WHERE session_id = ?1 AND kind = 'plan' ORDER BY pos DESC LIMIT 1"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| ERR_INVALID_DATA)?;
    let mut rows = stmt.query([session_id]).map_err(|_| ERR_INVALID_DATA)?;
    let Some(row) = rows.next().map_err(|_| ERR_INVALID_DATA)? else {
        return Ok(None);
    };
    let pos: i64 = row.get(0).map_err(|_| ERR_INVALID_DATA)?;
    if pos >= from {
        return Ok(None);
    }
    let decoded = read_column(row, 1, schema.has_json_zstd).map_err(|_| ERR_INVALID_DATA)?;
    let mut parsed: Value = serde_json::from_str(&decoded).map_err(|_| ERR_INVALID_DATA)?;
    if decoded.contains("\"blob\"") {
        resolve_entry_image_blob_refs(conn, schema, blobs_dir, session_id, &mut parsed)?;
    }
    if parsed.get("kind").and_then(Value::as_str) != Some("plan") {
        return Err(ERR_INVALID_DATA);
    }
    Ok(Some(parsed))
}

fn external_blob_exists(blobs_dir: &Path, hash: &str, expected_size: i64) -> bool {
    if !is_valid_sha256_hex(hash) {
        return false;
    }
    let Ok(size_u64) = u64::try_from(expected_size) else {
        return false;
    };
    let shard = blobs_dir.join(&hash[..2]);
    let Ok(shard_meta) = fs::symlink_metadata(&shard) else {
        return false;
    };
    if is_symlink_or_reparse(&shard_meta) || !shard_meta.is_dir() {
        return false;
    }
    let file_path = shard.join(hash);
    let Ok(meta) = fs::symlink_metadata(&file_path) else {
        return false;
    };
    !is_symlink_or_reparse(&meta) && meta.is_file() && meta.len() == size_u64
}

fn has_stored_blob(
    conn: &Connection,
    schema: &ThreadsSchema,
    blobs_dir: &Path,
    session_id: &str,
    hash: &str,
) -> Result<bool, &'static str> {
    if schema.has_blob_refs {
        let mut stmt = conn
            .prepare("SELECT size FROM blob_refs WHERE session_id = ?1 AND hash = ?2")
            .map_err(|_| ERR_INVALID_DATA)?;
        let mut rows = stmt
            .query(params![session_id, hash])
            .map_err(|_| ERR_INVALID_DATA)?;
        if let Some(row) = rows.next().map_err(|_| ERR_INVALID_DATA)? {
            let size: i64 = row.get(0).map_err(|_| ERR_INVALID_DATA)?;
            if external_blob_exists(blobs_dir, hash, size) {
                return Ok(true);
            }
        }
    }
    if schema.has_blobs {
        let mut stmt = conn
            .prepare("SELECT 1 FROM blobs WHERE session_id = ?1 AND hash = ?2 LIMIT 1")
            .map_err(|_| ERR_INVALID_DATA)?;
        let mut rows = stmt
            .query(params![session_id, hash])
            .map_err(|_| ERR_INVALID_DATA)?;
        if rows.next().map_err(|_| ERR_INVALID_DATA)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn value_to_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn resolve_single_image_ref(
    conn: &Connection,
    schema: &ThreadsSchema,
    blobs_dir: &Path,
    session_id: &str,
    ref_obj: &mut Map<String, Value>,
) -> Result<(), &'static str> {
    let Some(hash) = ref_obj
        .get("blob")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(());
    };
    if ref_obj.get("kind").and_then(Value::as_str) != Some("image") {
        return Ok(());
    }
    if has_stored_blob(conn, schema, blobs_dir, session_id, &hash)? {
        let mut replacement = Map::with_capacity(3);
        replacement.insert("kind".to_owned(), Value::String("image".to_owned()));
        if let Some(mime) = ref_obj.get("mimeType").cloned() {
            replacement.insert("mimeType".to_owned(), mime);
        }
        replacement.insert("blob".to_owned(), Value::String(hash));
        *ref_obj = replacement;
    } else {
        let label = value_to_js_string(ref_obj.get("mimeType"));
        let mut replacement = Map::with_capacity(2);
        replacement.insert("kind".to_owned(), Value::String("unsupported".to_owned()));
        replacement.insert("label".to_owned(), Value::String(label));
        *ref_obj = replacement;
    }
    Ok(())
}

/// Mirrors `decode_and_resolve_entry(..., inline_images = false)` in `thread_query.rs`.
fn resolve_entry_image_blob_refs(
    conn: &Connection,
    schema: &ThreadsSchema,
    blobs_dir: &Path,
    session_id: &str,
    entry: &mut Value,
) -> Result<(), &'static str> {
    let Some(obj) = entry.as_object_mut() else {
        return Ok(());
    };
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if matches!(kind.as_str(), "user" | "session_message" | "tool") {
        if let Some(items) = obj.get_mut("content").and_then(Value::as_array_mut) {
            for item in items {
                let Some(item_obj) = item.as_object_mut() else {
                    continue;
                };
                if item_obj.get("type").and_then(Value::as_str) != Some("ref") {
                    continue;
                }
                if let Some(ref_obj) = item_obj.get_mut("ref").and_then(Value::as_object_mut) {
                    resolve_single_image_ref(conn, schema, blobs_dir, session_id, ref_obj)?;
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// StoredSession parsing and validation (matching src/agent-host/threads/model.ts)
// ---------------------------------------------------------------------------

struct ParsedStoredSession {
    config: Vec<Value>,
    commands: Vec<Value>,
    usage: Option<Map<String, Value>>,
    subagent: Option<Map<String, Value>>,
    context: Option<Map<String, Value>>,
    side_chat: Option<Value>,
    speed: Option<Map<String, Value>>,
    last_request: Option<Map<String, Value>>,
    swarm: Option<Value>,
}

impl ParsedStoredSession {
    fn empty() -> Self {
        Self {
            config: Vec::new(),
            commands: Vec::new(),
            usage: None,
            subagent: None,
            context: None,
            side_chat: None,
            speed: None,
            last_request: None,
            swarm: None,
        }
    }
}

fn is_valid_config_option(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let ok_type = matches!(
        obj.get("type").and_then(Value::as_str),
        Some("select" | "boolean")
    );
    let ok_value = matches!(obj.get("value"), Some(Value::String(_) | Value::Bool(_)));
    obj.get("id").and_then(Value::as_str).is_some()
        && obj.get("name").and_then(Value::as_str).is_some()
        && ok_type
        && ok_value
}

fn is_valid_slash_command(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let ok_kind = match obj.get("kind") {
        None => true,
        Some(Value::String(s)) => matches!(s.as_str(), "command" | "skill"),
        _ => false,
    };
    obj.get("name").and_then(Value::as_str).is_some()
        && obj.get("description").and_then(Value::as_str).is_some()
        && ok_kind
}

fn is_valid_context_breakdown(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    let ok_model = matches!(obj.get("model"), Some(Value::Null | Value::String(_)));
    let ok_used = obj.get("used").and_then(Value::as_f64).is_some();
    let ok_size = obj.get("size").and_then(Value::as_f64).is_some();
    let ok_obs = obj.get("observedAt").and_then(Value::as_f64).is_some();
    let ok_cats = obj
        .get("categories")
        .and_then(Value::as_array)
        .is_some_and(|cats| {
            cats.iter().all(|c| {
                c.as_object().is_some_and(|co| {
                    co.get("name").and_then(Value::as_str).is_some()
                        && co.get("tokens").and_then(Value::as_f64).is_some()
                })
            })
        });
    let ok_lists = obj
        .get("lists")
        .and_then(Value::as_array)
        .is_some_and(|lists| {
            lists.iter().all(|l| {
                l.as_object().is_some_and(|lo| {
                    lo.get("name").and_then(Value::as_str).is_some()
                        && lo
                            .get("items")
                            .and_then(Value::as_array)
                            .is_some_and(|items| {
                                items.iter().all(|i| {
                                    i.as_object().is_some_and(|io| {
                                        io.get("name").and_then(Value::as_str).is_some()
                                            && io.get("tokens").and_then(Value::as_str).is_some()
                                    })
                                })
                            })
                })
            })
        });
    ok_model && ok_used && ok_size && ok_obs && ok_cats && ok_lists
}

fn is_nullable_finite_nonneg(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Null) => true,
        Some(v) => json_finite_nonneg_f64(v).is_some(),
        None => false,
    }
}

fn is_valid_speed_totals(obj: &Map<String, Value>) -> bool {
    obj.get("tokens").and_then(json_finite_nonneg_f64).is_some()
        && obj.get("ms").and_then(json_finite_pos_f64).is_some()
        && obj.get("requests").and_then(json_safe_pos_i64).is_some()
        && obj.get("approx").and_then(json_safe_nonneg_i64).is_some()
}

fn is_valid_output_speed(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.get("basis").and_then(Value::as_str) != Some(SPEED_BASIS) {
        return false;
    }
    let Some(last) = obj.get("last").and_then(Value::as_object) else {
        return false;
    };
    if last.get("tokens").and_then(json_finite_pos_f64).is_none()
        || last.get("ms").and_then(json_finite_pos_f64).is_none()
        || !matches!(last.get("approx"), Some(Value::Bool(_)))
        || !is_nullable_finite_nonneg(last.get("firstTokenMs"))
    {
        return false;
    }
    if let Some(st) = last.get("streamedTokens") {
        if json_finite_pos_f64(st).is_none() {
            return false;
        }
    }
    let Some(recent) = obj.get("recent").and_then(Value::as_array) else {
        return false;
    };
    if recent.is_empty()
        || !recent.iter().all(|r| {
            r.as_object().is_some_and(|ro| {
                ro.get("rate").and_then(json_finite_nonneg_f64).is_some()
                    && matches!(ro.get("approx"), Some(Value::Bool(_)))
                    && ro
                        .get("tokens")
                        .is_none_or(|t| json_finite_nonneg_f64(t).is_some())
            })
        })
    {
        return false;
    }
    let Some(turn) = obj.get("turn").and_then(Value::as_object) else {
        return false;
    };
    let ok_since = match turn.get("since") {
        Some(Value::Null) => true,
        Some(v) => v.as_f64().is_some_and(f64::is_finite),
        None => false,
    };
    if !ok_since || !is_valid_speed_totals(turn) {
        return false;
    }
    let Some(session) = obj.get("session").and_then(Value::as_object) else {
        return false;
    };
    if !is_valid_speed_totals(session) {
        return false;
    }
    if let Some(ft) = obj.get("firstToken") {
        let Some(ft_obj) = ft.as_object() else {
            return false;
        };
        if ft_obj.get("ms").and_then(json_finite_nonneg_f64).is_none()
            || ft_obj.get("requests").and_then(json_safe_pos_i64).is_none()
        {
            return false;
        }
    }
    true
}

fn is_valid_completed_last_request(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    obj.get("at").and_then(json_finite_nonneg_f64).is_some()
        && is_nullable_finite_nonneg(obj.get("input"))
        && is_nullable_finite_nonneg(obj.get("cacheRead"))
        && is_nullable_finite_nonneg(obj.get("cacheWrite"))
        && obj.get("output").and_then(json_finite_nonneg_f64).is_some()
        && is_nullable_finite_nonneg(obj.get("ms"))
}

fn parse_stored_session(raw_json: &str) -> Result<ParsedStoredSession, &'static str> {
    let val: Value = serde_json::from_str(raw_json).map_err(|_| ERR_INVALID_DATA)?;
    let obj = val.as_object().ok_or(ERR_INVALID_DATA)?;

    match obj.get("title") {
        Some(Value::Null | Value::String(_)) => {}
        _ => return Err(ERR_INVALID_DATA),
    }

    let config = obj
        .get("config")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    if !config.iter().all(is_valid_config_option) {
        return Err(ERR_INVALID_DATA);
    }

    let commands = obj
        .get("commands")
        .and_then(Value::as_array)
        .ok_or(ERR_INVALID_DATA)?;
    if !commands.iter().all(is_valid_slash_command) {
        return Err(ERR_INVALID_DATA);
    }

    let usage = match obj.get("usage") {
        Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(m.clone()),
        _ => return Err(ERR_INVALID_DATA),
    };

    let subagent = match obj.get("subagent") {
        Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(m.clone()),
        _ => return Err(ERR_INVALID_DATA),
    };

    let context = obj
        .get("context")
        .filter(|v| is_valid_context_breakdown(v))
        .and_then(Value::as_object)
        .cloned();

    let side_chat = obj.get("sideChat").filter(|v| v.is_object()).cloned();

    let speed = obj
        .get("speed")
        .filter(|v| is_valid_output_speed(v))
        .and_then(Value::as_object)
        .cloned();

    let last_request = obj
        .get("lastRequest")
        .filter(|v| is_valid_completed_last_request(v))
        .and_then(Value::as_object)
        .cloned();

    let swarm = obj.get("swarm").filter(|v| v.is_object()).cloned();

    Ok(ParsedStoredSession {
        config: config.clone(),
        commands: commands.clone(),
        usage,
        subagent,
        context,
        side_chat,
        speed,
        last_request,
        swarm,
    })
}

fn is_empty_stored_thread(
    record: &SessionRecordInfo,
    entries: &[Value],
    from: i64,
    older: Option<i64>,
    set_aside_count: i64,
) -> bool {
    if older.is_some() || set_aside_count > 0 {
        return false;
    }
    if record.acp_session_id.is_empty() {
        return false;
    }
    let harness = harness_of(&record.agent_id);
    if record.origin == "subagent" && (harness == "antigravity" || harness == "pi") {
        let has_content = entries
            .iter()
            .any(|e| e.get("kind").and_then(Value::as_str) != Some("turn_end"));
        return !has_content;
    }
    if !entries.is_empty() || from > 0 {
        return false;
    }
    if record.origin != "user" {
        return false;
    }
    if record.rewound || !record.queue.is_empty() || !record.pending_inter_session.is_empty() {
        return false;
    }
    record.imported
        || harness == "antigravity"
        || record.title_source.as_deref() == Some("agent")
        || record.title.is_some()
        || record.instructions_ahead
}

// ---------------------------------------------------------------------------
// Entry sanitization, settling, and wire projection (matching protocol.ts)
// ---------------------------------------------------------------------------

/// Strips leading `<kettu-bot-context>...</kettu-bot-context>` blocks, matching
/// `stripLegacyBotContext` in `src/shared/thread.ts` and `thread_query.rs`.
pub(super) fn strip_legacy_bot_context(text: &str) -> &str {
    if !text.contains("<kettu-bot-context>") {
        return text;
    }
    let mut rest = text;
    loop {
        let trimmed_start = rest.trim_start_matches(is_js_whitespace);
        let Some(after_open) = trimmed_start.strip_prefix("<kettu-bot-context>") else {
            break;
        };
        let Some(close_idx) = after_open.find("</kettu-bot-context>") else {
            break;
        };
        let mut after = &after_open[close_idx + "</kettu-bot-context>".len()..];
        let mut cursor = after;
        let mut matched_newline = false;
        loop {
            let spaces = cursor
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            let after_spaces = &cursor[spaces..];
            if let Some(next) = after_spaces.strip_prefix("\r\n") {
                cursor = next;
                matched_newline = true;
            } else if let Some(next) = after_spaces.strip_prefix('\n') {
                cursor = next;
                matched_newline = true;
            } else {
                break;
            }
        }
        if matched_newline {
            after = cursor;
        } else {
            let spaces = after
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            after = &after[spaces..];
        }
        if after.len() == rest.len() {
            break;
        }
        rest = after;
    }
    if rest.len() != text.len() && trim_js(rest).is_empty() {
        return "";
    }
    rest
}

fn clean_device_name(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    if utf16_len(raw) > 256 {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.chars() {
        let replace = is_js_whitespace(ch)
            || ch.is_control()
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if replace {
            if !in_space && !out.is_empty() {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    (!out.is_empty() && redact_log_text(&out) == out).then_some(out)
}

fn user_text(content: &[Value]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let texts: Vec<&str> = content
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            if obj.get("type").and_then(Value::as_str) != Some("text") {
                return None;
            }
            obj.get("text").and_then(Value::as_str)
        })
        .collect();

    for item in content {
        let Some(obj) = item.as_object() else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(raw) = obj.get("text").and_then(Value::as_str) {
                    let clean = strip_legacy_bot_context(raw);
                    if !clean.is_empty() {
                        parts.push(clean.to_owned());
                    }
                }
            }
            Some("ref") => {
                let Some(ref_obj) = obj.get("ref").and_then(Value::as_object) else {
                    continue;
                };
                match ref_obj.get("kind").and_then(Value::as_str) {
                    Some("link") => {
                        if let Some(name) = ref_obj.get("name").and_then(Value::as_str) {
                            parts.push(name.to_owned());
                        }
                    }
                    Some("plugin") => {
                        if let Some(word) = ref_obj.get("word").and_then(Value::as_str) {
                            let mention = format!("@{word}");
                            let present = texts
                                .iter()
                                .any(|t| strip_legacy_bot_context(t).contains(&mention));
                            if !present {
                                parts.push(mention);
                            }
                        }
                    }
                    Some("attachment") => {
                        if let Some(att) = ref_obj.get("attachment").and_then(Value::as_object) {
                            if att.get("type").and_then(Value::as_str) != Some("image") {
                                if let Some(name) = att.get("name").and_then(Value::as_str) {
                                    parts.push(name.to_owned());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn has_invalid_media_chars(s: &str) -> bool {
    s.chars().any(|c| {
        let code = c as u32;
        code <= 0x1f || code == 0x7f
    })
}

fn clean_media_name(raw: Option<&Value>) -> Option<String> {
    let text = trim_js(raw?.as_str()?);
    if text.is_empty() || has_invalid_media_chars(text) {
        return None;
    }
    // Truncate to 256 UTF-16 code units matching JS `.slice(0, 256)`.
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let u = ch.len_utf16();
        if units + u > 256 {
            break;
        }
        units += u;
        end = idx + ch.len_utf8();
    }
    Some(text[..end].to_owned())
}

fn clean_media_mime(raw: Option<&Value>) -> Option<String> {
    let lower = trim_js(raw?.as_str()?).to_ascii_lowercase();
    MEDIA_TYPES.contains(&lower.as_str()).then_some(lower)
}

fn is_valid_thumb_data_url(s: &str) -> bool {
    if s.is_empty() || utf16_len(s) > MAX_THUMB_DATA_URL_UNITS {
        return false;
    }
    if !s
        .get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/"))
    {
        return false;
    }
    let after = &s[11..];
    let Some(semi) = after.find(';') else {
        return false;
    };
    let subtype = &after[..semi];
    if !subtype.eq_ignore_ascii_case("png")
        && !subtype.eq_ignore_ascii_case("jpeg")
        && !subtype.eq_ignore_ascii_case("gif")
        && !subtype.eq_ignore_ascii_case("webp")
    {
        return false;
    }
    let tail = &after[semi + 1..];
    let Some(b64) = tail
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("base64,"))
        .map(|_| &tail[7..])
    else {
        return false;
    };
    !b64.is_empty()
        && b64
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn clean_thumb(raw: Option<&Value>) -> Option<String> {
    let s = raw?.as_str()?;
    is_valid_thumb_data_url(s).then(|| s.to_owned())
}

fn project_user_images(entry_id: &str, content: &[Value]) -> Vec<Value> {
    let mut images = Vec::new();
    for (index, item) in content.iter().enumerate() {
        if images.len() >= MAX_MESSAGE_IMAGES {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("ref") {
            continue;
        }
        let Some(ref_obj) = obj.get("ref").and_then(Value::as_object) else {
            continue;
        };
        match ref_obj.get("kind").and_then(Value::as_str) {
            Some("attachment") => {
                let Some(att) = ref_obj.get("attachment").and_then(Value::as_object) else {
                    continue;
                };
                if att.get("type").and_then(Value::as_str) != Some("image") {
                    continue;
                }
                let thumb = clean_thumb(att.get("thumb"));
                let blob = att
                    .get("blob")
                    .and_then(Value::as_str)
                    .filter(|h| is_valid_sha256_hex(h));
                let uri = att
                    .get("uri")
                    .and_then(Value::as_str)
                    .map(trim_js)
                    .filter(|u| {
                        !u.is_empty()
                            && utf16_len(u) <= MAX_MEDIA_PATH_UNITS
                            && !has_invalid_media_chars(u)
                    });
                let source = if let Some(hash) = blob {
                    json!({ "kind": "blob", "hash": hash })
                } else if let Some(path) = uri {
                    json!({ "kind": "file", "path": path })
                } else if thumb.is_some() {
                    json!({ "kind": "thumb" })
                } else {
                    continue;
                };
                let mut img = Map::new();
                img.insert("source".to_owned(), source);
                if let Some(name) = clean_media_name(att.get("name")) {
                    img.insert("name".to_owned(), Value::String(name));
                }
                if let Some(mime) = clean_media_mime(att.get("mimeType")) {
                    img.insert("mimeType".to_owned(), Value::String(mime));
                }
                if let Some(size) = att.get("size").and_then(json_safe_nonneg_i64) {
                    img.insert("size".to_owned(), Value::from(size));
                }
                if let Some(t) = thumb {
                    img.insert("thumb".to_owned(), Value::String(t));
                }
                if att.get("animated") == Some(&Value::Bool(true)) {
                    img.insert("animated".to_owned(), Value::Bool(true));
                }
                images.push(Value::Object(img));
            }
            Some("image") => {
                let mime = clean_media_mime(ref_obj.get("mimeType"));
                let source = if let Some(hash) = ref_obj
                    .get("blob")
                    .and_then(Value::as_str)
                    .filter(|h| is_valid_sha256_hex(h))
                {
                    json!({ "kind": "blob", "hash": hash })
                } else if ref_obj
                    .get("data")
                    .and_then(Value::as_str)
                    .is_some_and(|d| !d.is_empty())
                {
                    json!({ "kind": "entry", "entry": entry_id, "index": index })
                } else {
                    continue;
                };
                let mut img = Map::new();
                img.insert("source".to_owned(), source);
                if let Some(m) = mime {
                    img.insert("mimeType".to_owned(), Value::String(m));
                }
                images.push(Value::Object(img));
            }
            _ => {}
        }
    }
    images
}

fn is_media_image_name(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    if dot == 0 {
        return false;
    }
    let prev = name.as_bytes()[dot - 1];
    if prev == b'/' || prev == b'\\' {
        return false;
    }
    let ext = &name[dot + 1..];
    ext.eq_ignore_ascii_case("png")
        || ext.eq_ignore_ascii_case("jpg")
        || ext.eq_ignore_ascii_case("jpeg")
        || ext.eq_ignore_ascii_case("gif")
        || ext.eq_ignore_ascii_case("webp")
        || ext.eq_ignore_ascii_case("avif")
        || ext.eq_ignore_ascii_case("bmp")
        || ext.eq_ignore_ascii_case("ico")
        || ext.eq_ignore_ascii_case("svg")
}

fn file_basename(raw_path: &str) -> Option<String> {
    let trimmed = trim_js(raw_path);
    let end = trimmed
        .find(|c| c == '?' || c == '#')
        .unwrap_or(trimmed.len());
    let without_suffix = trimmed[..end].trim_end_matches(|c| c == '/' || c == '\\');
    let tail = without_suffix.rsplit(['/', '\\']).next().unwrap_or("");
    clean_media_name(Some(&Value::String(tail.to_owned())))
}

fn collapse_segments(segments: &[&str], rooted: bool) -> Vec<String> {
    let mut stack: Vec<String> = Vec::new();
    for &seg in segments {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.last().is_some_and(|s| s != "..") {
                stack.pop();
            } else if !rooted {
                stack.push("..".to_owned());
            }
        } else {
            stack.push(seg.to_owned());
        }
    }
    stack
}

fn is_drive_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'/')
}

fn normalize_path_key_null_project(raw_path: &str) -> String {
    let value = trim_js(raw_path);
    if value.is_empty() {
        return String::new();
    }
    let mut slashed = value.replace('\\', "/");
    if slashed.starts_with('/') && is_drive_abs(&slashed[1..]) {
        slashed.remove(0);
    }
    if is_drive_abs(&slashed) {
        let drive = slashed[..2].to_ascii_lowercase();
        let segs: Vec<&str> = slashed[2..].split('/').collect();
        let rest = collapse_segments(&segs, true).join("/");
        return format!("{drive}/{rest}").to_ascii_lowercase();
    }
    if slashed.starts_with("//") {
        let stripped = slashed.trim_start_matches('/');
        let parts: Vec<&str> = stripped.split('/').collect();
        let host = parts.first().copied().unwrap_or("").to_ascii_lowercase();
        let share = parts.get(1).copied().unwrap_or("").to_ascii_lowercase();
        let rest_slice = if parts.len() > 2 { &parts[2..] } else { &[] };
        let rest = collapse_segments(rest_slice, true).join("/");
        return if rest.is_empty() {
            format!("//{host}/{share}")
        } else {
            format!("//{host}/{share}/{rest}")
        }
        .to_ascii_lowercase();
    }
    if let Some(after) = slashed.strip_prefix('/') {
        let segs: Vec<&str> = after.split('/').collect();
        return format!("/{}", collapse_segments(&segs, true).join("/"));
    }
    if slashed == "~" || slashed.starts_with("~/") {
        let segs: Vec<&str> = slashed[1..].split('/').collect();
        let rest = collapse_segments(&segs, false).join("/");
        return if rest.is_empty() {
            "~".to_owned()
        } else {
            format!("~/{rest}")
        };
    }
    let segs: Vec<&str> = slashed.split('/').collect();
    collapse_segments(&segs, false).join("/")
}

fn is_completed_image_generation_tool(tool_kind: &str, status: &str, title: &str) -> bool {
    if status != "completed" || tool_kind != "other" {
        return false;
    }
    let trimmed = trim_js(title);
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "generate image" || trimmed == "\u{751f}\u{6210}\u{56fe}\u{7247}" {
        return true;
    }
    // Matches `/(?:^|[\s:\u{00b7}/_-])(image[_-]?generation|generate[_-]?image)(?:$|[\s:\u{00b7}/_-])/i`.
    for pat in [
        "image_generation",
        "image-generation",
        "imagegeneration",
        "generate_image",
        "generate-image",
        "generateimage",
    ] {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(pat) {
            let start = search_from + rel;
            let end = start + pat.len();
            let left_ok = start == 0
                || lower[..start].chars().next_back().is_some_and(|c| {
                    is_js_whitespace(c) || matches!(c, ':' | '\u{00b7}' | '/' | '_' | '-')
                });
            let right_ok = end == lower.len()
                || lower[end..].chars().next().is_some_and(|c| {
                    is_js_whitespace(c) || matches!(c, ':' | '\u{00b7}' | '/' | '_' | '-')
                });
            if left_ok && right_ok {
                return true;
            }
            search_from = start + 1;
        }
    }
    false
}

fn is_tool_content_digest(item: &Value) -> bool {
    item.as_object()
        .and_then(|o| o.get("type"))
        .and_then(Value::as_str)
        == Some("digest")
}

fn diff_path_of(item: &Value) -> Option<&str> {
    let obj = item.as_object()?;
    if is_tool_content_digest(item) {
        if obj.get("of").and_then(Value::as_str) == Some("diff") {
            return obj.get("path").and_then(Value::as_str);
        }
        return None;
    }
    if obj.get("type").and_then(Value::as_str) == Some("diff") {
        return obj.get("path").and_then(Value::as_str);
    }
    None
}

fn project_tool_images(
    entry_id: &str,
    tool_kind: &str,
    status: &str,
    title: &str,
    items: &[Value],
    locations: &[Value],
) -> (Vec<Value>, bool) {
    let mut images = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if images.len() >= MAX_MESSAGE_IMAGES {
            break;
        }
        if is_tool_content_digest(item) {
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("ref") {
            continue;
        }
        let Some(ref_obj) = obj.get("ref").and_then(Value::as_object) else {
            continue;
        };
        if ref_obj.get("kind").and_then(Value::as_str) != Some("image") {
            continue;
        }
        let mime = clean_media_mime(ref_obj.get("mimeType"));
        let source = if let Some(hash) = ref_obj
            .get("blob")
            .and_then(Value::as_str)
            .filter(|h| is_valid_sha256_hex(h))
        {
            json!({ "kind": "blob", "hash": hash })
        } else if ref_obj
            .get("data")
            .and_then(Value::as_str)
            .is_some_and(|d| !d.is_empty())
        {
            json!({ "kind": "entry", "entry": entry_id, "index": index })
        } else {
            continue;
        };
        let mut img = Map::new();
        img.insert("source".to_owned(), source);
        if let Some(m) = mime {
            img.insert("mimeType".to_owned(), Value::String(m));
        }
        images.push(Value::Object(img));
    }

    if images.is_empty() && tool_kind != "delete" {
        let mut raw_paths: Vec<&str> = Vec::new();
        for item in items {
            if let Some(p) = diff_path_of(item) {
                if is_media_image_name(p) {
                    raw_paths.push(p);
                }
            }
        }
        for loc in locations {
            if let Some(p) = loc
                .as_object()
                .and_then(|o| o.get("path"))
                .and_then(Value::as_str)
            {
                if is_media_image_name(p) {
                    raw_paths.push(p);
                }
            }
        }
        let mut seen = HashSet::new();
        for raw in raw_paths {
            if images.len() >= MAX_MESSAGE_IMAGES {
                break;
            }
            let trimmed = trim_js(raw);
            if trimmed.is_empty()
                || utf16_len(trimmed) > MAX_MEDIA_PATH_UNITS
                || has_invalid_media_chars(trimmed)
            {
                continue;
            }
            // Skip file:// URI normalization edge case by falling back only when needed;
            // normalizePathKey handles standard paths cleanly.
            let key = normalize_path_key_null_project(trimmed);
            if key.is_empty() || !seen.insert(key) {
                continue;
            }
            let mut img = Map::new();
            img.insert(
                "source".to_owned(),
                json!({ "kind": "file", "path": trimmed }),
            );
            if let Some(name) = file_basename(trimmed) {
                img.insert("name".to_owned(), Value::String(name));
            }
            images.push(Value::Object(img));
        }
    }

    let generated =
        !images.is_empty() && is_completed_image_generation_tool(tool_kind, status, title);
    (images, generated)
}

fn project_drawing(
    entry: &Map<String, Value>,
    status: &str,
    items: &[Value],
) -> Option<&'static str> {
    let tool_kind = entry.get("toolKind").and_then(Value::as_str)?;
    let title = entry.get("title").and_then(Value::as_str)?;
    if tool_kind != "other"
        || (status != "in_progress" && status != "failed")
        || (title != "Generate image" && title != "\u{751f}\u{6210}\u{56fe}\u{7247}")
        || entry.get("permission").is_some_and(|v| !v.is_null())
        || entry.get("permissionResult").is_some_and(|v| !v.is_null())
        || entry.get("elicitation").is_some_and(|v| !v.is_null())
        || entry.get("question").is_some_and(|v| !v.is_null())
        || entry.get("rawInput").is_some_and(|v| !v.is_null())
        || entry.get("structured").is_some_and(|v| !v.is_null())
        || entry.get("subtask").is_some_and(|v| !v.is_null())
        || entry
            .get("locations")
            .and_then(Value::as_array)
            .is_some_and(|l| !l.is_empty())
    {
        return None;
    }
    if status == "in_progress" {
        return items.is_empty().then_some("drawing");
    }
    let Some(first) = items.first() else {
        return Some("failed");
    };
    if items.len() != 1
        || is_tool_content_digest(first)
        || first.get("type").and_then(Value::as_str) != Some("markdown")
    {
        return None;
    }
    let reason = first.get("markdown").and_then(Value::as_str)?;
    let lower = reason.to_ascii_lowercase();
    if lower.starts_with("image generation usage limit reached")
        || reason
            .starts_with("\u{56fe}\u{7247}\u{751f}\u{6210}\u{989d}\u{5ea6}\u{5df2}\u{7528}\u{5b8c}")
    {
        return Some("quota");
    }
    if lower.contains("safety system")
        || lower.contains("content policy")
        || lower.contains("content_policy")
        || lower.contains("content-policy")
        || lower.contains("contentpolicy")
        || lower.contains("content filter")
        || lower.contains("content_filter")
        || lower.contains("content-filter")
        || lower.contains("contentfilter")
        || lower.contains("moderation")
    {
        return Some("refused");
    }
    if lower.contains("etimedout")
        || lower.contains("timeout")
        || lower.contains("time out")
        || lower.contains("time-out")
        || lower.contains("timed out")
        || lower.contains("deadline exceeded")
    {
        return Some("timeout");
    }
    if lower.contains("broken pipe")
        || lower.contains("econn")
        || lower.contains("enotfound")
        || lower.contains("eai_again")
        || lower.contains("enetunreach")
        || lower.contains("ehostunreach")
        || lower.contains("socket hang up")
        || lower.contains("no such host")
        || lower.contains("network is unreachable")
        || lower.contains("fetch failed")
        || lower.contains("connection reset")
        || lower.contains("connection refused")
        || lower.contains("connection closed")
        || lower.contains("connection aborted")
        || lower.contains("connection was reset")
        || lower.contains("connection was refused")
        || lower.contains("connection was closed")
        || lower.contains("connection was aborted")
    {
        return Some("connection");
    }
    Some("failed")
}

// ---------------------------------------------------------------------------
// MCP display classification (matching src/shared/mcp-call.ts and protocol.ts)
// ---------------------------------------------------------------------------

struct McpCall {
    server: String,
    tool: String,
    direct: bool,
}

struct DisplayMcpCalls {
    calls: Vec<McpCall>,
    allow_kettu_lookup: bool,
    unwrapped_args: Option<Map<String, Value>>,
}

fn is_lower_snake_ident(s: &str, max_len: usize) -> bool {
    !s.is_empty()
        && s.len() <= max_len
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_memory_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn mcp_call_of(title: &str) -> Option<McpCall> {
    let name = trim_js(title);
    if let Some(rest) = name.strip_prefix("mcp__") {
        if let Some(sep) = rest.find("__") {
            let server = &rest[..sep];
            let tool = &rest[sep + 2..];
            if !server.is_empty()
                && !tool.is_empty()
                && !server.chars().any(is_js_whitespace)
                && !tool.chars().any(is_js_whitespace)
            {
                return Some(McpCall {
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                    direct: true,
                });
            }
        }
    }
    if let Some(after_kettu) = name.strip_prefix("kettu") {
        let trimmed_after = after_kettu.trim_start_matches(is_js_whitespace);
        if let Some(rest) = trimmed_after
            .strip_prefix(':')
            .or_else(|| trimmed_after.strip_prefix('\u{ff1a}'))
        {
            let tool = rest.trim_start_matches(is_js_whitespace);
            if !tool.is_empty()
                && tool
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                return Some(McpCall {
                    server: KETTU_SERVER.to_owned(),
                    tool: tool.to_owned(),
                    direct: true,
                });
            }
        }
        let mut chars = after_kettu.chars();
        if let Some(sep) = chars.next() {
            if matches!(sep, '_' | '.' | '/') {
                let tool = chars.as_str();
                if !tool.is_empty()
                    && tool
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                {
                    return Some(McpCall {
                        server: KETTU_SERVER.to_owned(),
                        tool: tool.to_owned(),
                        direct: sep != '.',
                    });
                }
            }
        }
    }
    None
}

fn mcp_calls_of(title: &str) -> Option<Vec<McpCall>> {
    let mut calls = Vec::new();
    for part in title.split(',') {
        calls.push(mcp_call_of(part)?);
    }
    (!calls.is_empty()).then_some(calls)
}

fn parse_json_tool_input(raw: Option<&str>) -> Option<Map<String, Value>> {
    let trimmed = trim_js(raw?);
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()?
        .as_object()
        .cloned()
}

fn as_object_record(val: Option<&Value>) -> Option<Map<String, Value>> {
    match val? {
        Value::Object(m) => Some(m.clone()),
        Value::String(s) => {
            let trimmed = trim_js(s);
            if !trimmed.starts_with('{') {
                return None;
            }
            serde_json::from_str::<Value>(trimmed)
                .ok()?
                .as_object()
                .cloned()
        }
        _ => None,
    }
}

fn non_empty_trimmed(val: Option<&Value>) -> Option<String> {
    let s = trim_js(val?.as_str()?);
    (!s.is_empty()).then(|| s.to_owned())
}

fn strip_run_prefix(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.len() >= 4
        && b[0].eq_ignore_ascii_case(&b'r')
        && b[1].eq_ignore_ascii_case(&b'u')
        && b[2].eq_ignore_ascii_case(&b'n')
    {
        let rest = &s[3..];
        let trimmed = rest.trim_start_matches(is_js_whitespace);
        if trimmed.len() < rest.len() {
            return Some(trimmed);
        }
    }
    None
}

fn display_mcp_calls_of(title: &str, raw_input: Option<&str>) -> Option<DisplayMcpCalls> {
    if let Some(calls) = mcp_calls_of(title) {
        return Some(DisplayMcpCalls {
            calls,
            allow_kettu_lookup: true,
            unwrapped_args: None,
        });
    }
    let trimmed = trim_js(title);
    let stripped_run = strip_run_prefix(trimmed);
    let bare = stripped_run.unwrap_or(trimmed);
    if stripped_run.is_some() {
        if let Some(call) = mcp_call_of(bare) {
            return Some(DisplayMcpCalls {
                calls: vec![call],
                allow_kettu_lookup: true,
                unwrapped_args: None,
            });
        }
    }
    if bare == "call_mcp_tool" {
        if let Some(input) = parse_json_tool_input(raw_input) {
            let server = non_empty_trimmed(input.get("ServerName"))
                .or_else(|| non_empty_trimmed(input.get("serverName")))
                .or_else(|| non_empty_trimmed(input.get("server_name")));
            let tool = non_empty_trimmed(input.get("ToolName"))
                .or_else(|| non_empty_trimmed(input.get("toolName")))
                .or_else(|| non_empty_trimmed(input.get("tool_name")));
            if let (Some(server), Some(tool)) = (server, tool) {
                let raw_inner = input.get("Arguments").or_else(|| input.get("arguments"));
                let inner_args = match raw_inner {
                    None | Some(Value::Null) => Map::new(),
                    other => as_object_record(other).unwrap_or_default(),
                };
                if server == KETTU_SERVER && tool == GATEWAY_TOOL_NAME {
                    if let (Some(gw_tool), Some(gw_args)) = (
                        non_empty_trimmed(inner_args.get("tool")),
                        as_object_record(inner_args.get("arguments")),
                    ) {
                        let gw_server = non_empty_trimmed(inner_args.get("server"))
                            .unwrap_or_else(|| KETTU_SERVER.to_owned());
                        return Some(DisplayMcpCalls {
                            calls: vec![McpCall {
                                server: gw_server,
                                tool: gw_tool,
                                direct: true,
                            }],
                            allow_kettu_lookup: true,
                            unwrapped_args: Some(gw_args),
                        });
                    }
                }
                return Some(DisplayMcpCalls {
                    calls: vec![McpCall {
                        server,
                        tool,
                        direct: true,
                    }],
                    allow_kettu_lookup: true,
                    unwrapped_args: Some(inner_args),
                });
            }
        }
    }
    if stripped_run.is_some() {
        if let Some(rest) = bare.strip_prefix("mcp_") {
            if let Some(sep) = rest.find('_') {
                let server = &rest[..sep];
                let tool = &rest[sep + 1..];
                if !server.is_empty()
                    && !tool.is_empty()
                    && !server.chars().any(is_js_whitespace)
                    && !tool.chars().any(is_js_whitespace)
                {
                    return Some(DisplayMcpCalls {
                        calls: vec![McpCall {
                            server: server.to_owned(),
                            tool: tool.to_owned(),
                            direct: true,
                        }],
                        allow_kettu_lookup: server != KETTU_SERVER,
                        unwrapped_args: None,
                    });
                }
            }
        }
    }
    None
}

fn is_agy_any_mcp_title(title: &str) -> bool {
    let trimmed = trim_js(title);
    let bare = strip_run_prefix(trimmed).unwrap_or(trimmed);
    bare.eq_ignore_ascii_case("call_mcp_tool")
        || (bare.len() > 4
            && bare[..4].eq_ignore_ascii_case("mcp_")
            && !bare.chars().any(is_js_whitespace))
}

fn kettu_gateway_call_of(
    title: &str,
    raw_input: Option<&str>,
) -> Option<(String, Map<String, Value>)> {
    let trimmed = trim_js(title);
    let is_gw = match mcp_call_of(trimmed) {
        Some(single) => single.server == KETTU_SERVER && single.tool == GATEWAY_TOOL_NAME,
        None => trimmed == "mcp_kettu_call_kettu_tool" || trimmed == GATEWAY_TOOL_NAME,
    };
    if !is_gw {
        return None;
    }
    let input = parse_json_tool_input(raw_input)?;
    if let Some(raw_server) = input.get("server") {
        if !raw_server.is_null() {
            let s = trim_js(raw_server.as_str()?);
            if !s.is_empty() && s != KETTU_SERVER {
                return None;
            }
        }
    }
    let tool = non_empty_trimmed(input.get("tool"))?;
    let args = as_object_record(input.get("arguments"))?;
    Some((tool, args))
}

fn mcp_display(tool_kind: &str, title: &str, raw_input: Option<&str>) -> Option<Value> {
    let resolved = display_mcp_calls_of(title, raw_input);
    let Some(resolved) = resolved else {
        let is_mcp = is_agy_any_mcp_title(title);
        return (tool_kind == "execute" && is_mcp).then(|| json!({}));
    };
    let call = resolved.calls.first();
    if !resolved.allow_kettu_lookup
        || resolved.calls.len() != 1
        || call.is_none_or(|c| c.server != KETTU_SERVER)
    {
        return (tool_kind == "execute").then(|| json!({}));
    }
    let call = call.expect("checked length 1");
    let gateway = kettu_gateway_call_of(title, raw_input);
    let kettu_tool = gateway
        .as_ref()
        .map(|(t, _)| t.as_str())
        .unwrap_or(call.tool.as_str());
    if !is_lower_snake_ident(kettu_tool, 80) {
        return Some(json!({}));
    }
    if kettu_tool != "read_memory" || !call.direct {
        return Some(json!({ "kettuTool": kettu_tool }));
    }
    let kettu_tool = kettu_tool.to_owned();
    let args = gateway
        .map(|(_, a)| a)
        .or(resolved.unwrapped_args)
        .or_else(|| parse_json_tool_input(raw_input));
    let memory_id = args
        .as_ref()
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
        .filter(|id| is_memory_id(id));
    match memory_id {
        Some(id) => Some(json!({ "kettuTool": kettu_tool, "memoryId": id })),
        None => Some(json!({ "kettuTool": kettu_tool })),
    }
}

// ---------------------------------------------------------------------------
// Diff patch rendering and preview (matching diff-hunks.ts and working.ts)
// ---------------------------------------------------------------------------

struct DiffHunkRef<'a> {
    old_start: i64,
    new_start: i64,
    old_text: &'a str,
    new_text: &'a str,
    at_end: bool,
}

#[derive(Clone, Copy)]
enum DiffOp<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

fn split_hunk_lines_with_eol(text: &str, at_end: bool) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        match text[start..].find('\n') {
            None => {
                let tail = &text[start..];
                if at_end {
                    lines.push(tail.to_owned());
                } else {
                    lines.push(format!("{tail}\n"));
                }
                break;
            }
            Some(rel) => {
                let end = start + rel + 1;
                lines.push(text[start..end].to_owned());
                start = end;
            }
        }
    }
    lines
}

fn diff_lines_myers<'a>(
    old_lines: &'a [String],
    new_lines: &'a [String],
) -> Option<Vec<DiffOp<'a>>> {
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_old = &old_lines[prefix..old_lines.len() - suffix];
    let mid_new = &new_lines[prefix..new_lines.len() - suffix];
    let n = mid_old.len();
    let m = mid_new.len();
    if n + m > DIFF_MAX_LINES {
        return None;
    }
    if n == 0 && m == 0 {
        return Some(
            old_lines[..prefix]
                .iter()
                .map(|l| DiffOp::Equal(l.as_str()))
                .collect(),
        );
    }
    if n == 0 || m == 0 {
        let mut out = Vec::with_capacity(old_lines.len() + m);
        for l in &old_lines[..prefix] {
            out.push(DiffOp::Equal(l.as_str()));
        }
        for l in mid_old {
            out.push(DiffOp::Delete(l.as_str()));
        }
        for l in mid_new {
            out.push(DiffOp::Insert(l.as_str()));
        }
        for l in &old_lines[old_lines.len() - suffix..] {
            out.push(DiffOp::Equal(l.as_str()));
        }
        return Some(out);
    }

    let max_d = (n + m).min(DIFF_MAX_MYERS_D);
    let offset = max_d as isize;
    let mut v = vec![0i32; 2 * max_d + 1];
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut found_d: Option<usize> = None;

    for d in 0..=max_d {
        let lo = (offset - d as isize) as usize;
        let hi = (offset + d as isize) as usize;
        trace.push(v[lo..=hi].to_vec());
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let idx = (offset + k) as usize;
            let mut x = if d == 0 {
                0usize
            } else if k == -d_i || (k != d_i && v[idx - 1] < v[idx + 1]) {
                v[idx + 1] as usize
            } else {
                (v[idx - 1] + 1) as usize
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && mid_old[x] == mid_new[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x as i32;
            if x >= n && y >= m {
                found_d = Some(d);
                break;
            }
            k += 2;
        }
        if found_d.is_some() {
            break;
        }
    }

    let found_d = found_d?;
    let mut mid_ops: Vec<DiffOp<'a>> = Vec::new();
    let mut x = n as isize;
    let mut y = m as isize;
    for d in (1..=found_d).rev() {
        let prev = &trace[d];
        let d_i = d as isize;
        let k = x - y;
        let prev_k = if k == -d_i
            || (k != d_i && prev[(k - 1 + d_i) as usize] < prev[(k + 1 + d_i) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev[(prev_k + d_i) as usize] as isize;
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            mid_ops.push(DiffOp::Equal(mid_old[(x - 1) as usize].as_str()));
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            mid_ops.push(DiffOp::Insert(mid_new[(y - 1) as usize].as_str()));
            y -= 1;
        } else {
            mid_ops.push(DiffOp::Delete(mid_old[(x - 1) as usize].as_str()));
            x -= 1;
        }
    }
    while x > 0 && y > 0 {
        mid_ops.push(DiffOp::Equal(mid_old[(x - 1) as usize].as_str()));
        x -= 1;
        y -= 1;
    }
    mid_ops.reverse();

    let mut out = Vec::with_capacity(prefix + mid_ops.len() + suffix);
    for l in &old_lines[..prefix] {
        out.push(DiffOp::Equal(l.as_str()));
    }
    out.extend(mid_ops);
    for l in &old_lines[old_lines.len() - suffix..] {
        out.push(DiffOp::Equal(l.as_str()));
    }
    Some(out)
}

fn append_patch_line(out: &mut Vec<String>, prefix: char, line_with_eol: &str) {
    if let Some(stripped) = line_with_eol.strip_suffix('\n') {
        out.push(format!("{prefix}{stripped}"));
    } else {
        out.push(format!("{prefix}{line_with_eol}"));
        out.push(NO_NEWLINE_MARKER.to_owned());
    }
}

pub(super) fn structured_diff_body_lines(item: &Map<String, Value>) -> Option<Vec<String>> {
    let mut hunks: Vec<DiffHunkRef<'_>> = Vec::new();
    if let Some(arr) = item.get("hunks").and_then(Value::as_array) {
        if !arr.is_empty() {
            for h in arr {
                let ho = h.as_object()?;
                hunks.push(DiffHunkRef {
                    old_start: ho.get("oldStart").and_then(json_safe_nonneg_i64)?,
                    new_start: ho.get("newStart").and_then(json_safe_nonneg_i64)?,
                    old_text: ho.get("oldText").and_then(Value::as_str)?,
                    new_text: ho.get("newText").and_then(Value::as_str)?,
                    at_end: ho.get("atEnd") == Some(&Value::Bool(true)),
                });
            }
        }
    }
    if hunks.is_empty() {
        let old_text = match item.get("oldText") {
            Some(Value::String(s)) => s.as_str(),
            Some(Value::Null) => "",
            _ => return None,
        };
        let new_text = item.get("newText").and_then(Value::as_str)?;
        let has_explicit_starts = item
            .get("oldStart")
            .and_then(json_safe_nonneg_i64)
            .is_some()
            && item
                .get("newStart")
                .and_then(json_safe_nonneg_i64)
                .is_some()
            && item.get("oldText").is_some_and(Value::is_string);
        if has_explicit_starts {
            hunks.push(DiffHunkRef {
                old_start: item.get("oldStart").and_then(json_safe_nonneg_i64)?,
                new_start: item.get("newStart").and_then(json_safe_nonneg_i64)?,
                old_text,
                new_text,
                at_end: item.get("atEnd") == Some(&Value::Bool(true)),
            });
        } else {
            hunks.push(DiffHunkRef {
                old_start: 1,
                new_start: 1,
                old_text,
                new_text,
                at_end: true,
            });
        }
    }

    let mut body: Vec<String> = Vec::new();
    for hunk in hunks {
        let old_lines = split_hunk_lines_with_eol(hunk.old_text, hunk.at_end);
        let new_lines = split_hunk_lines_with_eol(hunk.new_text, hunk.at_end);
        let old_count = old_lines.len();
        let new_count = new_lines.len();
        let old_header_start = if old_count == 0 {
            (hunk.old_start - 1).max(0)
        } else {
            hunk.old_start
        };
        let new_header_start = if new_count == 0 {
            (hunk.new_start - 1).max(0)
        } else {
            hunk.new_start
        };
        body.push(format!(
            "@@ -{old_header_start},{old_count} +{new_header_start},{new_count} @@"
        ));

        let Some(ops) = diff_lines_myers(&old_lines, &new_lines) else {
            for l in &old_lines {
                append_patch_line(&mut body, '-', l);
            }
            for l in &new_lines {
                append_patch_line(&mut body, '+', l);
            }
            continue;
        };

        let mut pending_deletes: Vec<&str> = Vec::new();
        let mut pending_inserts: Vec<&str> = Vec::new();
        for op in ops {
            match op {
                DiffOp::Equal(line) => {
                    for d in pending_deletes.drain(..) {
                        append_patch_line(&mut body, '-', d);
                    }
                    for ins in pending_inserts.drain(..) {
                        append_patch_line(&mut body, '+', ins);
                    }
                    append_patch_line(&mut body, ' ', line);
                }
                DiffOp::Delete(line) => pending_deletes.push(line),
                DiffOp::Insert(line) => pending_inserts.push(line),
            }
        }
        for d in pending_deletes {
            append_patch_line(&mut body, '-', d);
        }
        for ins in pending_inserts {
            append_patch_line(&mut body, '+', ins);
        }
    }

    Some(body)
}

pub(super) fn slice_utf16_safe(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let u = ch.len_utf16();
        if units + u > max_units {
            break;
        }
        units += u;
        end = idx + ch.len_utf8();
    }
    &text[..end]
}

pub(super) fn patch_preview(body: &[String]) -> String {
    let mut remaining: isize = PATCH_PREVIEW_MAX_UNITS;
    let mut truncated = false;
    let mut lines: Vec<String> = Vec::new();
    for line in body {
        if remaining <= 0 || lines.len() >= PATCH_PREVIEW_MAX_LINES {
            truncated = true;
            break;
        }
        let text = match line.as_bytes().first() {
            Some(b'+' | b' ' | b'-') => {
                let mut s = String::with_capacity(line.len() + 1);
                s.push(line.as_bytes()[0] as char);
                s.push(' ');
                s.push_str(&line[1..]);
                s
            }
            _ => line.clone(),
        };
        let text_units = utf16_len(&text) as isize;
        if text_units > remaining {
            let cut = slice_utf16_safe(&text, remaining as usize);
            lines.push(cut.to_owned());
            truncated = true;
            remaining -= text_units + 1;
        } else {
            lines.push(text);
            remaining -= text_units + 1;
        }
    }
    if truncated {
        lines.push("\u{2026}".to_owned());
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Tool formatting and settled permission formatting
// ---------------------------------------------------------------------------

fn relative_display_path_null_project(target_path: &str) -> String {
    target_path.replace('\\', "/")
}

fn strip_outer_fence(markdown: &str) -> String {
    let trimmed = trim_js(markdown);
    if let Some(after_open) = trimmed.strip_prefix("```") {
        if let Some(nl) = after_open.find('\n') {
            let first_line = &after_open[..nl];
            let first_line_no_cr = first_line.strip_suffix('\r').unwrap_or(first_line);
            if !first_line_no_cr.contains('\r') {
                let body_and_end = &after_open[nl + 1..];
                if let Some(inner) = body_and_end.strip_suffix("```") {
                    let inner = inner
                        .strip_suffix("\r\n")
                        .or_else(|| inner.strip_suffix('\n'))
                        .unwrap_or(inner);
                    return inner
                        .replace("\r\n", "\n")
                        .trim_end_matches(is_js_whitespace)
                        .to_owned();
                }
            }
        }
    }
    trimmed.replace("\r\n", "\n")
}

fn format_diff_hunk(old_text: Option<&str>, new_text: &str) -> String {
    let mut lines = Vec::new();
    if let Some(old) = old_text {
        if !old.is_empty() {
            let norm = old.replace("\r\n", "\n");
            let stripped = norm.strip_suffix('\n').unwrap_or(&norm);
            for line in stripped.split('\n') {
                lines.push(format!("- {line}"));
            }
        }
    }
    if !new_text.is_empty() {
        let norm = new_text.replace("\r\n", "\n");
        let stripped = norm.strip_suffix('\n').unwrap_or(&norm);
        for line in stripped.split('\n') {
            lines.push(format!("+ {line}"));
        }
    }
    lines.join("\n")
}

fn format_tool_content_item(item: &Value) -> String {
    let Some(obj) = item.as_object() else {
        return String::new();
    };
    if is_tool_content_digest(item) {
        if obj.get("of").and_then(Value::as_str) == Some("diff") {
            let path = obj.get("path").and_then(Value::as_str).unwrap_or("");
            let size = obj.get("size").and_then(json_safe_nonneg_i64).unwrap_or(0);
            return format!(
                "{} ({size} bytes)",
                relative_display_path_null_project(path)
            );
        }
        let lines = obj.get("lines").and_then(json_safe_nonneg_i64).unwrap_or(0);
        return format!("({lines} lines)");
    }
    match obj.get("type").and_then(Value::as_str) {
        Some("markdown") => obj
            .get("markdown")
            .and_then(Value::as_str)
            .map(strip_outer_fence)
            .unwrap_or_default(),
        Some("diff") => {
            let path = obj.get("path").and_then(Value::as_str).unwrap_or("");
            let header = relative_display_path_null_project(path);
            let body = if let Some(hunks) = obj
                .get("hunks")
                .and_then(Value::as_array)
                .filter(|h| !h.is_empty())
            {
                hunks
                    .iter()
                    .filter_map(|h| {
                        let ho = h.as_object()?;
                        let os = ho.get("oldStart").and_then(json_safe_nonneg_i64)?;
                        let ns = ho.get("newStart").and_then(json_safe_nonneg_i64)?;
                        let ot = ho.get("oldText").and_then(Value::as_str);
                        let nt = ho.get("newText").and_then(Value::as_str).unwrap_or("");
                        Some(format!("@@ -{os} +{ns} @@\n{}", format_diff_hunk(ot, nt)))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                let ot = obj.get("oldText").and_then(Value::as_str);
                let nt = obj.get("newText").and_then(Value::as_str).unwrap_or("");
                format_diff_hunk(ot, nt)
            };
            if body.is_empty() {
                header
            } else {
                format!("{header}\n{body}")
            }
        }
        Some("ref") => {
            let Some(r) = obj.get("ref").and_then(Value::as_object) else {
                return String::new();
            };
            match r.get("kind").and_then(Value::as_str) {
                Some("link") => r
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                Some("attachment") => r
                    .get("attachment")
                    .and_then(Value::as_object)
                    .and_then(|a| a.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                _ => String::new(),
            }
        }
        _ => String::new(),
    }
}

fn format_locations(locations: &[Value]) -> String {
    locations
        .iter()
        .filter_map(|loc| {
            let obj = loc.as_object()?;
            let rel = relative_display_path_null_project(obj.get("path")?.as_str()?);
            match obj.get("line").and_then(json_safe_nonneg_i64) {
                Some(line) => Some(format!("{rel}:{line}")),
                None => Some(rel),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_tool_output(items: &[Value]) -> String {
    items
        .iter()
        .map(format_tool_content_item)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn format_tool_body(
    items: &[Value],
    locations: &[Value],
    raw_input: Option<&str>,
    description: Option<&str>,
    status: &str,
) -> String {
    let output = format_tool_output(items);
    if !output.is_empty() {
        return output;
    }
    if let Some(ri) = raw_input.filter(|s| !s.is_empty()) {
        return ri.to_owned();
    }
    if let Some(desc) = description.filter(|s| !s.is_empty()) {
        return desc.to_owned();
    }
    let locs = format_locations(locations);
    if !locs.is_empty() {
        return locs;
    }
    match status {
        "failed" => "Failed".to_owned(),
        "cancelled" => "Cancelled".to_owned(),
        "in_progress" => "Running...".to_owned(),
        _ => String::new(),
    }
}

fn format_permission_detail(
    entry: &Map<String, Value>,
    items: &[Value],
    locations: &[Value],
) -> String {
    let mut segments: Vec<String> = Vec::new();
    let title = entry.get("title").and_then(Value::as_str).unwrap_or("");
    if let Some(q) = entry
        .get("question")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        segments.push(q.to_owned());
    }
    if let Some(desc) = entry
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != title)
    {
        segments.push(desc.to_owned());
    }
    if let Some(ri) = entry
        .get("rawInput")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !segments.iter().any(|s| s == ri) {
            segments.push(ri.to_owned());
        }
    }
    let locs = format_locations(locations);
    if !locs.is_empty() && !segments.iter().any(|s| s == &locs) {
        segments.push(locs);
    }
    let output = format_tool_output(items);
    if !output.is_empty() && !segments.iter().any(|s| s == &output) {
        segments.push(output);
    }
    if segments.is_empty() {
        title.to_owned()
    } else {
        segments.join("\n\n")
    }
}

fn map_settled_permission_tool(
    entry: &Map<String, Value>,
    entry_id: &str,
    items: &[Value],
    locations: &[Value],
    had_pending_permission: bool,
) -> Result<Value, &'static str> {
    let elicitation_obj = entry.get("elicitation").and_then(Value::as_object);
    let is_url_elicitation = elicitation_obj
        .and_then(|e| e.get("kind"))
        .and_then(Value::as_str)
        == Some("url");
    if elicitation_obj.is_some() && !is_url_elicitation {
        // Non-URL elicitation forms are not projected by read-only history replay.
        return Err(ERR_UNSUPPORTED);
    }

    let url_server = if is_url_elicitation {
        review::sanitize_authorization_server(
            elicitation_obj
                .and_then(|e| e.get("server"))
                .and_then(Value::as_str),
        )
    } else {
        None
    };

    let title = if is_url_elicitation {
        url_server.clone().unwrap_or_default()
    } else {
        entry
            .get("title")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID_DATA)?
            .to_owned()
    };
    let question = entry.get("question").and_then(Value::as_str);

    // After `settled()`, any pending permission becomes `"withdrawn"`.
    let settled_result: Value = if had_pending_permission {
        Value::String("withdrawn".to_owned())
    } else {
        entry
            .get("permissionResult")
            .cloned()
            .ok_or(ERR_INVALID_DATA)?
    };

    let answered_structured = settled_result.as_object().is_some_and(|r| {
        r.get("questions").is_some_and(|v| !v.is_null())
            || r.get("fields").is_some_and(|v| !v.is_null())
    });
    let detail = if is_url_elicitation {
        String::new()
    } else if answered_structured || question.is_some() {
        question.unwrap_or("").to_owned()
    } else {
        format_permission_detail(entry, items, locations)
    };

    let settled_authorization = if is_url_elicitation {
        url_server.map(|server| {
            let origin = elicitation_obj
                .and_then(|e| e.get("url"))
                .and_then(Value::as_str)
                .and_then(review::authorization_origin);
            json!({
                "server": server,
                "origin": origin,
                "canOpen": false,
            })
        })
    } else {
        None
    };

    let mut out = Map::new();
    out.insert("kind".to_owned(), Value::String("permission".to_owned()));
    out.insert("entry".to_owned(), Value::String(entry_id.to_owned()));
    out.insert("title".to_owned(), Value::String(title));
    out.insert("detail".to_owned(), Value::String(detail));
    if !is_url_elicitation {
        if let Some(q) = question {
            out.insert("question".to_owned(), Value::String(q.to_owned()));
        }
    }
    if let Some(auth) = settled_authorization {
        out.insert("authorization".to_owned(), auth);
    }

    match &settled_result {
        Value::String(s) if s == "cancelled" || s == "withdrawn" => {
            out.insert("approved".to_owned(), Value::Bool(false));
            out.insert("result".to_owned(), Value::String(s.clone()));
        }
        Value::Object(res) => {
            let kind = res
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| {
                    matches!(
                        *k,
                        "allow_once" | "allow_always" | "reject_once" | "reject_always"
                    )
                })
                .ok_or(ERR_INVALID_DATA)?;
            let approved = matches!(kind, "allow_once" | "allow_always");
            out.insert("approved".to_owned(), Value::Bool(approved));
            out.insert("result".to_owned(), Value::String(kind.to_owned()));
            if let Some(qs) = res.get("questions").and_then(Value::as_array) {
                let count = qs
                    .iter()
                    .filter(|q| {
                        q.as_object()
                            .and_then(|qo| qo.get("answered"))
                            .and_then(Value::as_bool)
                            == Some(true)
                    })
                    .count();
                out.insert("answered".to_owned(), Value::from(count));
            } else if res.get("fields").is_some_and(|v| !v.is_null()) {
                out.insert("submitted".to_owned(), Value::Bool(true));
            } else if !is_url_elicitation {
                if let Some(name) = res.get("name").and_then(Value::as_str) {
                    out.insert("answer".to_owned(), Value::String(name.to_owned()));
                }
            }
        }
        _ => return Err(ERR_INVALID_DATA),
    }

    Ok(Value::Object(out))
}

fn project_turn_end(entry: &Map<String, Value>) -> Option<Value> {
    let stop_reason = entry.get("stopReason").and_then(Value::as_str)?;
    if !matches!(
        stop_reason,
        "end_turn" | "cancelled" | "max_tokens" | "max_turn_requests" | "refusal"
    ) {
        return None;
    }
    let duration_ms = entry
        .get("durationMs")
        .and_then(json_finite_nonneg_f64)
        .unwrap_or(0.0);

    let mut out = Map::new();
    out.insert(
        "stopReason".to_owned(),
        Value::String(stop_reason.to_owned()),
    );
    out.insert("durationMs".to_owned(), Value::from(duration_ms));

    if let Some(usage_obj) = entry.get("usage").and_then(Value::as_object) {
        if let Some(projected_usage) = project_turn_usage(usage_obj) {
            out.insert("usage".to_owned(), projected_usage);
        }
    }
    Some(Value::Object(out))
}

fn project_turn_usage(raw: &Map<String, Value>) -> Option<Value> {
    let models_arr = raw.get("models").and_then(Value::as_array)?;
    if models_arr.is_empty() {
        return None;
    }
    let cost_usd = match raw.get("costUsd") {
        Some(Value::Null) => Value::Null,
        Some(v) => Value::from(json_finite_nonneg_f64(v)?),
        None => return None,
    };
    let partial_cost = match raw.get("partialCost") {
        None => false,
        Some(Value::Bool(true)) => true,
        _ => return None,
    };
    let subscription = match raw.get("subscription") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return None,
    };
    if let Some(p) = raw.get("pricesAsOf") {
        if !p.is_string() {
            return None;
        }
    }

    let mut models = Vec::with_capacity(models_arr.len());
    for item in models_arr {
        let mo = item.as_object()?;
        let model = mo.get("model").and_then(Value::as_str)?;
        // GPUI deserializes token counts as u64, so reject fractional or negative values.
        let input = mo.get("input").and_then(json_safe_nonneg_i64)? as u64;
        let output = mo.get("output").and_then(json_safe_nonneg_i64)? as u64;
        let cache_read = mo.get("cacheRead").and_then(json_safe_nonneg_i64)? as u64;
        let cache_write = mo.get("cacheWrite").and_then(json_safe_nonneg_i64)? as u64;
        let reasoning = match mo.get("reasoning") {
            None => None,
            Some(v) => Some(json_safe_nonneg_i64(v)? as u64),
        };
        let model_cost = match mo.get("costUsd") {
            Some(Value::Null) => Value::Null,
            Some(v) => Value::from(json_finite_nonneg_f64(v)?),
            None => return None,
        };
        let mut m = Map::new();
        m.insert("model".to_owned(), Value::String(model.to_owned()));
        m.insert("input".to_owned(), Value::from(input));
        m.insert("output".to_owned(), Value::from(output));
        if let Some(r) = reasoning.filter(|&r| r > 0) {
            m.insert("reasoning".to_owned(), Value::from(r));
        }
        m.insert("cacheRead".to_owned(), Value::from(cache_read));
        m.insert("cacheWrite".to_owned(), Value::from(cache_write));
        m.insert("costUsd".to_owned(), model_cost);
        models.push(Value::Object(m));
    }

    let mut out = Map::new();
    out.insert("models".to_owned(), Value::Array(models));
    out.insert("costUsd".to_owned(), cost_usd);
    if partial_cost {
        out.insert("partialCost".to_owned(), Value::Bool(true));
    }
    if let Some(sub) = subscription {
        out.insert("subscription".to_owned(), Value::Bool(sub));
    }
    Some(Value::Object(out))
}

fn map_thread_entries(
    session_id: &str,
    entries: &[Value],
    earlier_plan: Option<&Value>,
    children: &HashSet<String>,
) -> Result<(Vec<Value>, Option<Value>, bool), &'static str> {
    let mut messages: Vec<Value> = Vec::new();
    let mut plan: Option<Value> = earlier_plan.cloned();
    let mut plan_current = true;
    let mut turn_user_idx: Option<usize> = None;
    let mut turn_last_assistant_idx: Option<usize> = None;
    let mut turn_ended = false;

    for raw_entry in entries {
        let obj = raw_entry.as_object().ok_or(ERR_INVALID_DATA)?;
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID_DATA)?;
        let entry_id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or(ERR_INVALID_DATA)?;

        if kind == "turn_end" {
            if !turn_ended {
                turn_ended = true;
                if let Some(wire_end) = project_turn_end(obj) {
                    let stop_reason = wire_end
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(idx) = turn_last_assistant_idx {
                        if let Some(target) = messages[idx].as_object_mut() {
                            if target.get("kind").and_then(Value::as_str) == Some("assistant") {
                                target.insert("turnEnd".to_owned(), wire_end);
                            }
                        }
                    } else if let Some(idx) = turn_user_idx {
                        if stop_reason != "end_turn" {
                            if let Some(target) = messages[idx].as_object_mut() {
                                if target.get("kind").and_then(Value::as_str) == Some("user") {
                                    target.insert("turnEnd".to_owned(), wire_end);
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }

        if kind == "plan" {
            plan = Some(raw_entry.clone());
            plan_current = true;
            continue;
        }

        let is_user_approval = kind == "user" && obj.get("approval") == Some(&Value::Bool(true));
        let is_user_steered = kind == "user" && obj.get("steered") == Some(&Value::Bool(true));
        let is_notice_bg_end =
            kind == "notice" && obj.get("backgroundEnded") == Some(&Value::Bool(true));

        if kind == "user" && !is_user_approval && !is_user_steered {
            if obj.get("from").is_none_or(Value::is_null) {
                plan_current = false;
            }
            turn_user_idx = None;
            turn_last_assistant_idx = None;
            turn_ended = false;
        } else if is_notice_bg_end {
            turn_user_idx = None;
            turn_last_assistant_idx = None;
            turn_ended = false;
        } else if turn_ended && matches!(kind, "agent" | "tool" | "thought" | "compaction") {
            turn_user_idx = None;
            turn_last_assistant_idx = None;
            turn_ended = false;
        }

        let mapped: Option<Value> = match kind {
            "user" => {
                if is_user_approval {
                    None
                } else if let Some(handoff) = obj
                    .get("from")
                    .and_then(Value::as_object)
                    .and_then(|f| f.get("handoff"))
                    .and_then(Value::as_object)
                {
                    Some(review::project_bot_handoff_result(entry_id, handoff)?)
                } else {
                    let content = obj
                        .get("content")
                        .and_then(Value::as_array)
                        .ok_or(ERR_INVALID_DATA)?;
                    let text = user_text(content);
                    let images = project_user_images(entry_id, content);
                    if text.is_empty() && images.is_empty() {
                        None
                    } else {
                        let at = obj.get("at").and_then(json_safe_pos_i64);
                        let device_name = obj
                            .get("device")
                            .and_then(Value::as_object)
                            .and_then(|d| d.get("name"))
                            .and_then(clean_device_name);
                        let no_edit = obj.get("from").is_some_and(|v| !v.is_null())
                            || obj.get("kettu") == Some(&Value::Bool(true))
                            || obj.get("device").is_some_and(|v| !v.is_null())
                            || obj.get("channel").is_some_and(|v| !v.is_null())
                            || obj.get("shown") == Some(&Value::Bool(true))
                            || obj
                                .get("attached")
                                .and_then(Value::as_array)
                                .is_some_and(|a| !a.is_empty())
                            || content.iter().any(|item| {
                                item.as_object().is_none_or(|io| {
                                    io.get("type").and_then(Value::as_str) != Some("text")
                                        || io.get("command").is_some_and(|v| !v.is_null())
                                })
                            });
                        let mut m = Map::new();
                        m.insert("kind".to_owned(), Value::String("user".to_owned()));
                        m.insert("text".to_owned(), Value::String(text));
                        if let Some(ts) = at {
                            m.insert("at".to_owned(), Value::from(ts));
                        }
                        if let Some(dn) = device_name {
                            m.insert("deviceName".to_owned(), Value::String(dn));
                        }
                        if is_user_steered {
                            m.insert("steered".to_owned(), Value::Bool(true));
                        }
                        if no_edit {
                            m.insert("noEdit".to_owned(), Value::Bool(true));
                        }
                        if !images.is_empty() {
                            m.insert("images".to_owned(), Value::Array(images));
                        }
                        Some(Value::Object(m))
                    }
                }
            }
            "agent" => {
                let raw_markdown = obj
                    .get("markdown")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let markdown = review::strip_suggestion_marker(raw_markdown);
                // After `settled()`, streaming is false, so empty agent replies are omitted.
                if markdown.is_empty() {
                    None
                } else {
                    let mut m = Map::new();
                    m.insert("kind".to_owned(), Value::String("assistant".to_owned()));
                    m.insert("text".to_owned(), Value::String(markdown));
                    if let Some(at) = obj.get("at").and_then(json_safe_nonneg_i64) {
                        m.insert("at".to_owned(), Value::from(at));
                    }
                    Some(Value::Object(m))
                }
            }
            "thought" => {
                let markdown = obj
                    .get("markdown")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                if markdown.is_empty() {
                    None
                } else {
                    Some(json!({
                        "kind": "tool",
                        "title": "Thinking",
                        "body": markdown,
                    }))
                }
            }
            "subagent" | "session_started" => {
                let child_id = obj
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                if parse_entry_id(child_id).is_some()
                    && child_id != session_id
                    && children.contains(child_id)
                {
                    Some(json!({
                        "kind": "subagent",
                        "sessionId": child_id,
                    }))
                } else {
                    None
                }
            }
            "tool" => {
                let raw_status = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let status = if raw_status == "pending" || raw_status == "in_progress" {
                    "cancelled"
                } else {
                    raw_status
                };
                let tool_kind = obj
                    .get("toolKind")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let title = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let items = obj
                    .get("content")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let locations = obj
                    .get("locations")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let has_pending_perm = obj.get("permission").is_some_and(|v| !v.is_null());
                let has_perm_result = obj.get("permissionResult").is_some_and(|v| !v.is_null());

                if has_pending_perm || has_perm_result {
                    Some(map_settled_permission_tool(
                        obj,
                        entry_id,
                        items,
                        locations,
                        has_pending_perm,
                    )?)
                } else if let Some(elic) = obj
                    .get("elicitation")
                    .and_then(Value::as_object)
                    .filter(|e| e.get("kind").and_then(Value::as_str) == Some("url"))
                {
                    let server = review::sanitize_authorization_server(
                        elic.get("server").and_then(Value::as_str),
                    )
                    .unwrap_or_default();
                    Some(json!({
                        "kind": "tool",
                        "title": server,
                        "body": "",
                        "info": {
                            "kind": tool_kind,
                            "status": status,
                            "path": Value::Null,
                            "changes": [],
                        }
                    }))
                } else {
                    let raw_input = obj.get("rawInput").and_then(Value::as_str);
                    let description = obj.get("description").and_then(Value::as_str);
                    let (images, generated_images) =
                        project_tool_images(entry_id, tool_kind, status, title, items, locations);
                    let display = mcp_display(tool_kind, title, raw_input);
                    let drawing = if display.is_none() && images.is_empty() {
                        project_drawing(obj, status, items)
                    } else {
                        None
                    };
                    let mut path_val: Option<String> = locations
                        .first()
                        .and_then(Value::as_object)
                        .and_then(|l| l.get("path"))
                        .and_then(Value::as_str)
                        .map(relative_display_path_null_project);
                    let mut changes: Vec<Value> = Vec::new();
                    let undone = obj.get("undone") == Some(&Value::Bool(true));

                    if status == "completed" && !undone {
                        for item in items {
                            if is_tool_content_digest(item) {
                                continue;
                            }
                            let Some(io) = item.as_object() else {
                                continue;
                            };
                            if io.get("type").and_then(Value::as_str) != Some("diff") {
                                continue;
                            }
                            let Some(raw_file) = io.get("path").and_then(Value::as_str) else {
                                continue;
                            };
                            let file = relative_display_path_null_project(raw_file);
                            let Some(body_lines) = structured_diff_body_lines(io) else {
                                continue;
                            };
                            let mut additions = 0usize;
                            let mut deletions = 0usize;
                            for line in &body_lines {
                                if line.starts_with('+') {
                                    additions += 1;
                                } else if line.starts_with('-') {
                                    deletions += 1;
                                }
                            }
                            let created = io.get("oldText").is_some_and(Value::is_null);
                            if additions > 0 || deletions > 0 || created {
                                changes.push(json!({
                                    "path": file,
                                    "created": created,
                                    "additions": additions,
                                    "deletions": deletions,
                                    "preview": patch_preview(&body_lines),
                                }));
                                if path_val.is_none() {
                                    path_val = Some(file);
                                }
                            }
                        }
                    }

                    let mut info = Map::new();
                    info.insert("kind".to_owned(), Value::String(tool_kind.to_owned()));
                    info.insert("status".to_owned(), Value::String(status.to_owned()));
                    if let Some(d) = display {
                        info.insert("mcpDisplay".to_owned(), d);
                    }
                    info.insert(
                        "path".to_owned(),
                        match path_val {
                            Some(p) => Value::String(p),
                            None => Value::Null,
                        },
                    );
                    info.insert("changes".to_owned(), Value::Array(changes));
                    if !images.is_empty() {
                        info.insert("images".to_owned(), Value::Array(images));
                    }
                    if generated_images {
                        info.insert("generatedImages".to_owned(), Value::Bool(true));
                    }
                    if let Some(dr) = drawing {
                        info.insert("drawing".to_owned(), Value::String(dr.to_owned()));
                    }

                    let body = if drawing.is_some() {
                        String::new()
                    } else {
                        format_tool_body(items, locations, raw_input, description, status)
                    };

                    Some(json!({
                        "kind": "tool",
                        "title": title,
                        "body": body,
                        "info": Value::Object(info),
                    }))
                }
            }
            "notice" => {
                if obj.get("dismissed") == Some(&Value::Bool(true)) {
                    None
                } else {
                    let title = obj
                        .get("title")
                        .and_then(Value::as_str)
                        .ok_or(ERR_INVALID_DATA)?;
                    let description = obj
                        .get("description")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let is_marker = obj.get("restarted") == Some(&Value::Bool(true))
                        || is_notice_bg_end
                        || obj.get("runsOn").is_some_and(|v| !v.is_null());
                    if is_marker {
                        let text = match (title.is_empty(), description) {
                            (true, Some(d)) => d.to_owned(),
                            (false, Some(d)) => format!("{title} \u{00b7} {d}"),
                            (false, None) => title.to_owned(),
                            (true, None) => String::new(),
                        };
                        let mut m = Map::new();
                        m.insert("kind".to_owned(), Value::String("marker".to_owned()));
                        m.insert("text".to_owned(), Value::String(text));
                        if is_notice_bg_end {
                            m.insert("roundBreak".to_owned(), Value::Bool(true));
                        }
                        Some(Value::Object(m))
                    } else {
                        let text = match description {
                            Some(d) => format!("{title}\n\n{d}"),
                            None => title.to_owned(),
                        };
                        Some(json!({
                            "kind": "assistant",
                            "text": text,
                        }))
                    }
                }
            }
            "compaction" => {
                let raw_status = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .ok_or(ERR_INVALID_DATA)?;
                let status = if raw_status == "in_progress" {
                    "cancelled"
                } else {
                    raw_status
                };
                let summary = obj.get("summary").and_then(Value::as_str).unwrap_or("");
                Some(json!({
                    "kind": "tool",
                    "title": format!("Compaction ({status})"),
                    "body": summary,
                }))
            }
            "session_message" => None,
            // Project supported rich persisted review entries; unknown or scope-dependent kinds fail closed.
            _ => review::project_review_entry(obj)?,
        };

        if let Some(mut msg) = mapped {
            if let Some(m) = msg.as_object_mut() {
                m.insert(
                    "anchor".to_owned(),
                    Value::String(message_anchor(session_id, entry_id)),
                );
            }
            let idx = messages.len();
            let is_nonempty_assistant = kind == "agent"
                && msg.get("kind").and_then(Value::as_str) == Some("assistant")
                && msg
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !trim_js(t).is_empty());
            let is_turn_user = kind == "user"
                && !is_user_steered
                && msg.get("kind").and_then(Value::as_str) == Some("user");
            messages.push(msg);
            if is_turn_user {
                turn_user_idx = Some(idx);
            } else if is_nonempty_assistant {
                turn_last_assistant_idx = Some(idx);
            }
        }
    }

    Ok((messages, plan, plan_current))
}

// ---------------------------------------------------------------------------
// HostInfo / DisplayInfo builder (matching protocol.ts, replica.ts, usage.ts)
// ---------------------------------------------------------------------------

fn selected_config_option<'a>(
    config: &'a [Value],
    category: &str,
) -> Option<&'a Map<String, Value>> {
    config.iter().find_map(|item| {
        let obj = item.as_object()?;
        if obj.get("category").and_then(Value::as_str) == Some(category)
            && obj.get("type").and_then(Value::as_str) == Some("select")
        {
            Some(obj)
        } else {
            None
        }
    })
}

fn selected_choice_name(option: &Map<String, Value>) -> Option<String> {
    let value = option.get("value")?;
    let choices = option.get("choices").and_then(Value::as_array)?;
    choices.iter().find_map(|choice| {
        let co = choice.as_object()?;
        if co.get("value") == Some(value) {
            co.get("name").and_then(Value::as_str).map(str::to_owned)
        } else {
            None
        }
    })
}

fn collaboration_value(agent_id: &str, config: &[Value]) -> Option<String> {
    if harness_of(agent_id) != "codex" {
        return None;
    }
    config.iter().find_map(|item| {
        let obj = item.as_object()?;
        if obj.get("id").and_then(Value::as_str) != Some(CODEX_COLLABORATION_OPTION_ID)
            || obj.get("category").and_then(Value::as_str) != Some("other")
            || obj.get("type").and_then(Value::as_str) != Some("select")
        {
            return None;
        }
        let val = obj.get("value").and_then(Value::as_str)?;
        if val != "default" && val != "plan" {
            return None;
        }
        let choices = obj.get("choices").and_then(Value::as_array)?;
        if choices.len() != 2 {
            return None;
        }
        let has_default = choices.iter().any(|c| {
            c.as_object()
                .and_then(|co| co.get("value"))
                .and_then(Value::as_str)
                == Some("default")
        });
        let has_plan = choices.iter().any(|c| {
            c.as_object()
                .and_then(|co| co.get("value"))
                .and_then(Value::as_str)
                == Some("plan")
        });
        (has_default && has_plan).then(|| val.to_owned())
    })
}

fn is_valid_display_label(value: &str) -> bool {
    !trim_js(value).is_empty()
        && utf16_len(value) <= 160
        && !value.contains('@')
        && !value.contains("://")
        && !value.chars().any(char::is_control)
}

fn is_gpt55_or_later(model: &str) -> bool {
    let tail = match model.find('/') {
        Some(idx) => &model[idx + 1..],
        None => model,
    };
    let Some(rest) = tail
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("gpt-"))
        .map(|_| &tail[4..])
    else {
        return false;
    };
    let major_end = rest.bytes().take_while(u8::is_ascii_digit).count();
    if major_end == 0 {
        return false;
    }
    let Ok(major) = rest[..major_end].parse::<u32>() else {
        return false;
    };
    if major > 5 {
        return true;
    }
    if major < 5 {
        return false;
    }
    let after = &rest[major_end..];
    let Some(after_dot) = after.strip_prefix('.') else {
        return false;
    };
    let minor_end = after_dot.bytes().take_while(u8::is_ascii_digit).count();
    if minor_end == 0 {
        return false;
    }
    after_dot[..minor_end]
        .parse::<u32>()
        .is_ok_and(|minor| minor >= 5)
}

fn is_claude_model(model: &str) -> bool {
    let tail = match model.find('/') {
        Some(idx) => &model[idx + 1..],
        None => model,
    };
    tail.len() >= 7 && tail[..7].eq_ignore_ascii_case("claude-")
}

fn is_claude_code_alias(model: &str) -> bool {
    let base = match model.find('[') {
        Some(idx) => {
            if !model.ends_with(']') || model[idx + 1..model.len() - 1].contains(']') {
                return false;
            }
            &model[..idx]
        }
        None => model,
    };
    base.eq_ignore_ascii_case("default")
        || base.eq_ignore_ascii_case("opus")
        || base.eq_ignore_ascii_case("sonnet")
        || base.eq_ignore_ascii_case("haiku")
        || base.eq_ignore_ascii_case("fable")
        || base.eq_ignore_ascii_case("opusplan")
}

fn is_gemini_model(model: &str) -> bool {
    let tail = match model.find('/') {
        Some(idx) => &model[idx + 1..],
        None => model,
    };
    tail.len() >= 7 && tail[..7].eq_ignore_ascii_case("gemini-")
}

fn is_gemini_cli_alias(model: &str) -> bool {
    if model.eq_ignore_ascii_case("auto")
        || model.eq_ignore_ascii_case("pro")
        || model.eq_ignore_ascii_case("flash")
        || model.eq_ignore_ascii_case("flash-lite")
    {
        return true;
    }
    if let Some(rest) = model
        .get(..12)
        .filter(|p| p.eq_ignore_ascii_case("auto-gemini-"))
        .map(|_| &model[12..])
    {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    }
    false
}

fn provider_for_cache_no_account(agent_id: &str, model: Option<&str>) -> Option<String> {
    let harness = harness_of(agent_id);
    if harness == "claude-code" {
        return match model {
            None => Some("anthropic".to_owned()),
            Some(m) if is_claude_model(m) || is_claude_code_alias(m) => {
                Some("anthropic".to_owned())
            }
            Some(_) => None,
        };
    }
    if harness == "codex" {
        return None;
    }
    if harness == "antigravity" {
        let m = model?;
        if is_claude_model(m) {
            return Some("anthropic".to_owned());
        }
        if is_gemini_model(m) {
            return Some("google".to_owned());
        }
        return None;
    }
    if harness == "gemini" {
        return match model {
            None => Some("google".to_owned()),
            Some(m) if is_gemini_model(m) || is_gemini_cli_alias(m) => Some("google".to_owned()),
            Some(_) => None,
        };
    }
    if harness != "opencode" && harness != "pi" {
        return None;
    }
    let m = model?;
    let slash = m.find('/')?;
    if slash == 0 {
        return None;
    }
    let provider = m[..slash].to_ascii_lowercase();
    if provider == "openai-codex" {
        return Some("openai".to_owned());
    }
    if matches!(
        provider.as_str(),
        "google" | "google-vertex" | "google-gemini-cli" | "gemini"
    ) {
        return is_gemini_model(m).then(|| "google".to_owned());
    }
    Some(provider)
}

fn documented_cache_ttl(provider: Option<&str>, model: Option<&str>) -> Option<i64> {
    match provider? {
        "anthropic" => Some(5 * MINUTE_MS),
        "google" => Some(HOUR_MS),
        "openai" => {
            if model.is_some_and(is_gpt55_or_later) {
                Some(30 * MINUTE_MS)
            } else {
                Some(5 * MINUTE_MS)
            }
        }
        _ => None,
    }
}

fn display_cache_expiry(
    agent_id: &str,
    config: &[Value],
    usage: Option<&Map<String, Value>>,
    record: &SessionRecordInfo,
) -> Option<Value> {
    let usage = usage?;
    let used = usage.get("used").and_then(json_safe_nonneg_i64)? as u64;
    if used < CACHE_NOTICE_MIN_TOKENS {
        return None;
    }
    let cache = usage.get("cache")?.as_object()?;
    let last_request_at = cache.get("lastRequestAt").and_then(json_safe_pos_i64)?;
    let mut explicit_ttl = cache.get("ttl").and_then(json_safe_pos_i64);
    if explicit_ttl.is_none()
        && record.cache_ttl.is_some()
        && record.cache_last_request_at == Some(last_request_at)
    {
        explicit_ttl = record.cache_ttl;
    }
    let model = selected_config_option(config, "model")
        .and_then(|o| o.get("value"))
        .and_then(Value::as_str)
        .filter(|s| !trim_js(s).is_empty());

    let (ttl, estimate) = if let Some(t) = explicit_ttl {
        (t, false)
    } else {
        let provider = provider_for_cache_no_account(agent_id, model);
        let doc_ttl = documented_cache_ttl(provider.as_deref(), model)?;
        (doc_ttl, true)
    };
    let expires_at = last_request_at.checked_add(ttl)?;
    if expires_at > MAX_SAFE_INT || expires_at <= last_request_at {
        return None;
    }
    Some(json!({
        "used": used,
        "lastRequestAt": last_request_at,
        "expiresAt": expires_at,
        "estimate": estimate,
    }))
}

fn display_context(
    breakdown: Option<&Map<String, Value>>,
    usage: Option<&Map<String, Value>>,
) -> Value {
    let Some(bd) = breakdown else {
        return Value::Null;
    };
    let bd_used = bd.get("used").and_then(json_safe_nonneg_i64).unwrap_or(0);
    let bd_size = bd.get("size").and_then(json_safe_nonneg_i64).unwrap_or(0);
    let context_key = format!("{bd_used}/{bd_size}");
    let stale = usage.is_some_and(|u| {
        let pending = u.get("pending") == Some(&Value::Bool(true));
        let u_used = u.get("used").and_then(json_safe_nonneg_i64);
        let u_size = u.get("size").and_then(json_safe_nonneg_i64);
        match (pending, u_used, u_size) {
            (false, Some(uu), Some(us)) if uu > 0 && us > 0 => context_key != format!("{uu}/{us}"),
            _ => false,
        }
    });
    let categories: Vec<Value> = bd
        .get("categories")
        .and_then(Value::as_array)
        .map(|cats| {
            cats.iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    let name = obj.get("name").and_then(Value::as_str)?;
                    if !is_valid_display_label(name) {
                        return None;
                    }
                    let tokens = obj.get("tokens").and_then(json_safe_nonneg_i64)? as u64;
                    let share = match obj.get("share").and_then(json_finite_nonneg_f64) {
                        Some(s) => Value::from(s),
                        None => Value::Null,
                    };
                    Some(json!({
                        "name": name,
                        "tokens": tokens,
                        "share": share,
                        "items": [],
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut out = Map::new();
    if stale {
        out.insert("stale".to_owned(), Value::Bool(true));
    }
    out.insert("loading".to_owned(), Value::Bool(false));
    out.insert("error".to_owned(), Value::Bool(false));
    out.insert("categories".to_owned(), Value::Array(categories));
    Value::Object(out)
}

fn display_usage(
    usage: Option<&Map<String, Value>>,
    last_request: Option<&Map<String, Value>>,
) -> Value {
    let tokens = usage
        .and_then(|u| u.get("tokens"))
        .and_then(Value::as_object)
        .and_then(|t| {
            let total = t.get("total").and_then(json_safe_nonneg_i64)? as u64;
            let input = t.get("input").and_then(json_safe_nonneg_i64)? as u64;
            let output = t.get("output").and_then(json_safe_nonneg_i64)? as u64;
            let thought = t
                .get("thought")
                .and_then(json_safe_nonneg_i64)
                .map(|v| v as u64);
            let cache_read = t
                .get("cacheRead")
                .and_then(json_safe_nonneg_i64)
                .map(|v| v as u64);
            let cache_write = t
                .get("cacheWrite")
                .and_then(json_safe_nonneg_i64)
                .map(|v| v as u64);
            Some(json!({
                "total": total,
                "input": input,
                "output": output,
                "thought": thought,
                "cacheRead": cache_read,
                "cacheWrite": cache_write,
            }))
        });

    let cost = usage
        .and_then(|u| u.get("cost"))
        .and_then(Value::as_object)
        .and_then(|c| {
            let amount = c.get("amount").and_then(json_finite_nonneg_f64)?;
            let currency = c.get("currency").and_then(Value::as_str)?;
            if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
                return None;
            }
            let estimated = c.get("source").and_then(Value::as_str) == Some("estimated");
            let partial = estimated && c.get("partial") == Some(&Value::Bool(true));
            Some(json!({
                "amount": amount,
                "currency": currency,
                "estimated": estimated,
                "partial": partial,
            }))
        });

    let last_req = last_request.and_then(|last| {
        let at = last.get("at").and_then(json_safe_nonneg_i64)?;
        let input = last
            .get("input")
            .and_then(json_safe_nonneg_i64)
            .map(|v| v as u64);
        let output = last
            .get("output")
            .and_then(json_safe_nonneg_i64)
            .map(|v| v as u64);
        let cache_read = last
            .get("cacheRead")
            .and_then(json_safe_nonneg_i64)
            .map(|v| v as u64);
        let cache_write = last
            .get("cacheWrite")
            .and_then(json_safe_nonneg_i64)
            .map(|v| v as u64);
        let ms = last
            .get("ms")
            .and_then(json_safe_nonneg_i64)
            .map(|v| v as u64);
        Some(json!({
            "at": at,
            "input": input,
            "output": output,
            "cacheRead": cache_read,
            "cacheWrite": cache_write,
            "ms": ms,
        }))
    });

    if tokens.is_none() && cost.is_none() && last_req.is_none() {
        Value::Null
    } else {
        json!({
            "tokens": tokens,
            "cost": cost,
            "lastRequest": last_req,
        })
    }
}

fn build_host_info(
    record: &SessionRecordInfo,
    stored: &ParsedStoredSession,
    plan_entry: Option<&Value>,
    plan_current: bool,
    entries: &[Value],
    plan_children: &HashMap<String, plan::PlanChildInfo>,
) -> Result<Value, &'static str> {
    let model_opt = selected_config_option(&stored.config, "model");
    let effort_opt = selected_config_option(&stored.config, "thought_level");
    let mode_opt = selected_config_option(&stored.config, "mode");

    let model_name = model_opt.and_then(selected_choice_name);
    let effort_name = effort_opt.and_then(selected_choice_name);
    let mode_name = mode_opt.and_then(selected_choice_name);
    let mode_value = mode_opt
        .and_then(|m| m.get("value"))
        .and_then(Value::as_str);

    // Compute shownUsage(session.usage, session.context?.breakdown).
    let (context_percent, context_used, context_size) = match stored.usage.as_ref() {
        Some(u) => {
            let pending = u.get("pending") == Some(&Value::Bool(true));
            let mut used = u.get("used").and_then(json_safe_nonneg_i64);
            let mut size = u.get("size").and_then(json_safe_nonneg_i64);
            if !pending && used == Some(0) {
                if let Some(bd) = stored.context.as_ref() {
                    if let (Some(bu), Some(bs)) = (
                        bd.get("used").and_then(json_safe_nonneg_i64),
                        bd.get("size").and_then(json_safe_nonneg_i64),
                    ) {
                        if bs > 0 {
                            used = Some(bu);
                            size = Some(bs);
                        }
                    }
                }
            }
            match (pending, used, size) {
                (false, Some(uu), Some(us)) if us > 0 && uu >= 0 => {
                    let pct = (((100.0 * uu as f64) / us as f64) + 0.5).floor() as u64;
                    (Some(pct.min(100) as u8), Some(uu as u64), Some(us as u64))
                }
                _ => (None, None, None),
            }
        }
        None => (None, None, None),
    };

    let mut info = Map::new();
    // A retry remains available after a rebind only if both stores still
    // describe a failure. Never revive an old notice followed by a newer turn.
    let status =
        if record.last_turn_failed && record.interrupted.is_none() && record.origin == "user" {
            let last = entries
                .iter()
                .rev()
                .find(|e| e["kind"] != "git" && !(e["kind"] == "notice" && e["dismissed"] == true));
            match last {
                Some(e) if e["kind"] == "notice" && e["cause"] == "turn_failed" => {
                    if e["description"] == "auth_required" {
                        "auth_required"
                    } else {
                        "failed"
                    }
                }
                _ => "closed",
            }
        } else {
            "closed"
        };
    info.insert("status".to_owned(), Value::String(status.to_owned()));
    info.insert(
        "fullAccess".to_owned(),
        Value::Bool(mode_value.is_some_and(|v| is_full_access_mode(v, &record.agent_id))),
    );
    if let Some(val) = mode_value {
        info.insert(
            "modeLook".to_owned(),
            Value::String(mode_look(val, &record.agent_id).to_owned()),
        );
    }
    if let Some(collab) = collaboration_value(&record.agent_id, &stored.config) {
        info.insert("collaboration".to_owned(), Value::String(collab));
    }
    info.insert(
        "title".to_owned(),
        match &record.effective_title {
            Some(t) => Value::String(t.clone()),
            None => Value::Null,
        },
    );
    info.insert("createdAt".to_owned(), Value::from(record.created_at));
    info.insert("updatedAt".to_owned(), Value::from(record.updated_at));
    info.insert("turnStartedAt".to_owned(), Value::Null);

    // Closed view has `turnStartedAt === null`; speed matches only when `speed.turn.since === null`.
    if let Some(speed) = stored.speed.as_ref() {
        let (output_rate, first_token_ms) = metadata::display_speed_info(speed);
        if let Some(rate) = output_rate {
            info.insert("outputRate".to_owned(), Value::from(rate));
        }
        if let Some(first) = first_token_ms {
            info.insert("firstTokenMs".to_owned(), Value::from(first));
        }
    }

    info.insert("suggestion".to_owned(), Value::Null);
    info.insert(
        "model".to_owned(),
        model_name.map_or(Value::Null, Value::String),
    );
    info.insert(
        "effort".to_owned(),
        effort_name.map_or(Value::Null, Value::String),
    );
    info.insert(
        "mode".to_owned(),
        mode_name.map_or(Value::Null, Value::String),
    );
    info.insert(
        "contextPercent".to_owned(),
        context_percent.map_or(Value::Null, Value::from),
    );
    info.insert(
        "contextUsed".to_owned(),
        context_used.map_or(Value::Null, Value::from),
    );
    info.insert(
        "contextSize".to_owned(),
        context_size.map_or(Value::Null, Value::from),
    );
    info.insert(
        "context".to_owned(),
        display_context(stored.context.as_ref(), stored.usage.as_ref()),
    );
    info.insert(
        "usage".to_owned(),
        display_usage(stored.usage.as_ref(), stored.last_request.as_ref()),
    );
    info.insert("plan".to_owned(), Value::Null);

    if let Some(plan_obj) = plan_entry.and_then(Value::as_object) {
        let task_plan = plan::project_task_plan(
            plan_obj,
            plan_current,
            entries,
            plan_children,
            record.last_turn_ended_at,
        )?;
        info.insert("taskPlan".to_owned(), task_plan);
    }

    if let Some(expiry) = display_cache_expiry(
        &record.agent_id,
        &stored.config,
        stored.usage.as_ref(),
        record,
    ) {
        info.insert("cacheExpiry".to_owned(), expiry);
    }

    if let Some(intr) = &record.interrupted {
        let mut io = Map::new();
        io.insert("at".to_owned(), Value::from(intr.at));
        io.insert("reason".to_owned(), Value::String(intr.reason.to_owned()));
        io.insert(
            "waitingForUser".to_owned(),
            Value::Bool(intr.waiting_for_user),
        );
        io.insert(
            "waitingBackground".to_owned(),
            Value::Bool(intr.waiting_background),
        );
        if let Some(ref ver) = intr.from_version {
            io.insert("fromVersion".to_owned(), Value::String(ver.clone()));
        }
        info.insert("interruption".to_owned(), Value::Object(io));
    }

    let swarm_supported = stored.commands.iter().any(|cmd| {
        cmd.as_object()
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str)
            .is_some_and(|n| trim_js(n).eq_ignore_ascii_case("swarm"))
    });
    if swarm_supported {
        info.insert("swarmSupported".to_owned(), Value::Bool(true));
    }

    let raw_worker = stored
        .subagent
        .as_ref()
        .and_then(|s| s.get("swarmMember"))
        .filter(|v| v.is_object());
    if let Some(swarm) = metadata::display_swarm(stored.swarm.as_ref(), raw_worker) {
        info.insert("swarm".to_owned(), swarm);
    }

    Ok(Value::Object(info))
}
