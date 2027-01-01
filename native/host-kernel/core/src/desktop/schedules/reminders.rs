//! Local Rust implementation of the desktop `reminders` service and reminder due dispatcher.
//!
//! Strictly compatible with `<profile>/state/reminders.json` (`version: 1`) and
//! `native/desktop/preview/live-reminders.ts` / `src/agent-host/reminders/store.ts`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

use super::storage::{
    MAX_SMALL_JSON_BYTES, SessionsIndex, canonical_profile_key, check_allowed_keys, cut_text,
    decode_entry_json, has_control_chars, has_forbidden_reminder_multiline, is_js_whitespace,
    json_finite_i64, new_uuid_v4, open_threads_readonly, read_safe_json, sqlite_column_exists,
    sqlite_table_exists, trim_js, utf16_len, write_json_atomic,
};
use super::time_calc::{TzResolver, parse_once_civil, resolve_local_wall_time, wall_of};

const REMINDERS_VERSION: i64 = 1;
const MAX_ID_CHARS: usize = 200;
const MAX_NOTE_CHARS: usize = 200;
const MAX_NOTE_INPUT_CHARS: usize = 1_000;
const MAX_LAST_REPLY_CHARS: usize = 2_000;
const MAX_AHEAD_MS: i64 = 5 * 366 * 24 * 60 * 60 * 1_000;
const MAX_DONE: usize = 100;
const PAGE_SIZE: usize = 500;
const UNDO_MS: i64 = 8_000;
const MAX_UNDOS_PER_PROFILE: usize = 512;
pub const REMINDER_LATE_MS: i64 = 2 * 60_000;

/// Metadata for a reminder that just transitioned `pending -> due`, matching
/// `src/agent-host/reminders/service.ts::ReminderService::due`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueReminderAlert {
    pub id: String,
    pub session_id: String,
    pub at: i64,
    pub due_at: i64,
    pub note: Option<String>,
    pub late: bool,
    pub session_title: Option<String>,
    pub agent_id: Option<String>,
}

/// Outcome of evaluating due reminders or session visibility transitions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemindersDueOutcome {
    pub events: Vec<Value>,
    pub fired: Vec<DueReminderAlert>,
    pub next_due_at: Option<i64>,
}

const REMINDER_HANDLED: &str = "reminder_handled";
const REMINDER_CHANGED: &str = "reminder_changed";

const LIST_KEYS: &[&str] = &["action", "cursor"];
const SET_KEYS: &[&str] = &[
    "action",
    "sessionId",
    "at",
    "wall",
    "note",
    "id",
    "expected",
];
const EXPECTED_KEYS: &[&str] = &["at", "wall", "note"];
const COMPLETE_KEYS: &[&str] = &["action", "sessionId", "id", "how"];
const LAST_REPLY_KEYS: &[&str] = &["action", "sessionId"];
const REVISION_KEYS: &[&str] = &["action", "sessionId", "id", "updatedAt"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReminderStatus {
    Pending,
    Due,
    Done,
}

impl ReminderStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Due => "due",
            Self::Done => "done",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "due" => Some(Self::Due),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReminderHow {
    Opened,
    Done,
}

impl ReminderHow {
    fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Done => "done",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "opened" => Some(Self::Opened),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionReminder {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) at: i64,
    pub(crate) wall: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) set_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) status: ReminderStatus,
    pub(crate) due_at: Option<i64>,
    pub(crate) done_at: Option<i64>,
    pub(crate) how: Option<ReminderHow>,
}

impl SessionReminder {
    pub(crate) fn to_value(&self) -> Value {
        let mut obj = Map::with_capacity(11);
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("sessionId".into(), Value::String(self.session_id.clone()));
        obj.insert("at".into(), json!(self.at));
        if let Some(wall) = &self.wall {
            obj.insert("wall".into(), Value::String(wall.clone()));
        }
        if let Some(note) = &self.note {
            obj.insert("note".into(), Value::String(note.clone()));
        }
        obj.insert("setAt".into(), json!(self.set_at));
        obj.insert("updatedAt".into(), json!(self.updated_at));
        obj.insert(
            "status".into(),
            Value::String(self.status.as_str().to_owned()),
        );
        if let Some(due_at) = self.due_at {
            obj.insert("dueAt".into(), json!(due_at));
        }
        if let Some(done_at) = self.done_at {
            obj.insert("doneAt".into(), json!(done_at));
        }
        if let Some(how) = self.how {
            obj.insert("how".into(), Value::String(how.as_str().to_owned()));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug)]
struct ExpectedReminder {
    at: i64,
    wall: Option<String>,
    note: Option<String>,
}

#[derive(Clone, Debug)]
struct UndoEntry {
    id: String,
    after: i64,
    before: Option<SessionReminder>,
    expires_at: i64,
}

#[derive(Clone, Debug)]
struct ListSnapshot {
    key: String,
    reminders: Vec<SessionReminder>,
    next_cursor: Option<String>,
}

#[derive(Default)]
struct ProfileState {
    undos: HashMap<String, UndoEntry>,
    snapshot: Option<ListSnapshot>,
    hidden: HashSet<String>,
    hidden_initialized: bool,
}

static STATE: OnceLock<Mutex<HashMap<PathBuf, ProfileState>>> = OnceLock::new();

fn state_map() -> &'static Mutex<HashMap<PathBuf, ProfileState>> {
    STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_profile_state<R>(profile: &Path, f: impl FnOnce(&mut ProfileState) -> R) -> R {
    let key = canonical_profile_key(profile);
    let mut guard = state_map().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.entry(key).or_default();
    f(entry)
}

fn prune_expired_undos(state: &mut ProfileState, now: i64) {
    state.undos.retain(|_, entry| entry.expires_at > now);
    if state.undos.len() > MAX_UNDOS_PER_PROFILE {
        let mut keys: Vec<(String, i64)> = state
            .undos
            .iter()
            .map(|(k, v)| (k.clone(), v.expires_at))
            .collect();
        keys.sort_by_key(|(_, exp)| *exp);
        let drop_count = state.undos.len() - MAX_UNDOS_PER_PROFILE;
        for (k, _) in keys.into_iter().take(drop_count) {
            state.undos.remove(&k);
        }
    }
}

#[cfg(test)]
pub(crate) fn clear_profile_memory(profile: &Path) {
    let key = canonical_profile_key(profile);
    if let Ok(mut guard) = state_map().lock() {
        guard.remove(&key);
    }
}

// ---------------------------------------------------------------------------
// Public entrypoints
// ---------------------------------------------------------------------------

pub(crate) fn handle(
    profile: &Path,
    data: &Value,
    sessions: &[(String, String)],
    now: i64,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_with_tz(profile, data, sessions, now, &TzResolver::local())
}

pub(crate) fn handle_with_tz(
    profile: &Path,
    data: &Value,
    sessions: &[(String, String)],
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err("invalid_request");
    };
    match action {
        "list" => handle_list(profile, obj, sessions, tz),
        "set" => handle_set(profile, obj, sessions, now, tz),
        "cancel" => handle_cancel(profile, obj, sessions, now, tz),
        "complete" => handle_complete(profile, obj, sessions, now, tz),
        "lastReply" => handle_last_reply(profile, obj, sessions),
        "undo" => handle_undo(profile, obj, sessions, now, tz),
        _ => Err("unsupported_op"),
    }
}

/// Evaluates pending reminders at `now`, transitions due reminders to `"due"` on disk
/// (and updates `wall`-shifted times if the local timezone moved), and returns the
/// `token = 0` `reminders` notification `data` payloads (`{"event":"changed","reminder":...}`).
///
/// Writes atomically to `state/reminders.json` before returning any notification so an
/// interrupted or failed write never announces a reminder twice. Never writes when nothing changed.
pub(crate) fn due(profile: &Path, now: i64) -> Result<Vec<Value>, &'static str> {
    Ok(due_detailed(profile, now)?.events)
}

#[cfg(test)]
pub(crate) fn due_with_tz(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
) -> Result<Vec<Value>, &'static str> {
    Ok(due_detailed_with_tz(profile, now, tz)?.events)
}

/// Evaluates pending reminders at `now`, atomically persists due transitions and timezone-shifted
/// `wall` updates, and returns wire events, `DueReminderAlert`s (with `late` flag), and `next_due_at`.
pub(crate) fn due_detailed(profile: &Path, now: i64) -> Result<RemindersDueOutcome, &'static str> {
    due_detailed_with_tz(profile, now, &TzResolver::local())
}

pub(crate) fn due_detailed_with_tz(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
) -> Result<RemindersDueOutcome, &'static str> {
    let sessions = SessionsIndex::load(profile)?;
    if !sessions.file_exists {
        return Ok(RemindersDueOutcome::default());
    }
    let Some(mut reminders) = load_reminders_file(profile)? else {
        return Ok(RemindersDueOutcome::default());
    };
    if reminders.is_empty() {
        return Ok(RemindersDueOutcome::default());
    }

    let mut changed = false;
    let mut notifications: Vec<Value> = Vec::new();
    let mut fired: Vec<DueReminderAlert> = Vec::new();
    let mut clear_undo_sessions: Vec<String> = Vec::new();
    let mut next_due_at: Option<i64> = None;

    for item in &mut reminders {
        if item.status != ReminderStatus::Pending || !sessions.is_active(&item.session_id) {
            continue;
        }
        let effective_at = effective_reminder_at(item, tz)?;
        if effective_at > now {
            next_due_at = Some(match next_due_at {
                Some(prev) => prev.min(effective_at),
                None => effective_at,
            });
            if effective_at != item.at {
                item.at = effective_at;
                item.updated_at = stamp(Some(item), now);
                changed = true;
                if is_safe_projected(item) {
                    notifications.push(changed_event(item));
                }
            }
            continue;
        }
        item.at = effective_at;
        item.status = ReminderStatus::Due;
        item.due_at = Some(now);
        item.updated_at = stamp(Some(item), now);
        changed = true;
        clear_undo_sessions.push(item.session_id.clone());
        let session_info = sessions.by_id.get(&item.session_id);
        fired.push(DueReminderAlert {
            id: item.id.clone(),
            session_id: item.session_id.clone(),
            at: item.at,
            due_at: now,
            note: item.note.clone(),
            late: now.saturating_sub(item.at) >= REMINDER_LATE_MS,
            session_title: session_info.and_then(|s| s.title.clone()),
            agent_id: session_info.and_then(|s| s.agent_id.clone()),
        });
        if is_safe_projected(item) {
            notifications.push(changed_event(item));
        }
    }

    if !changed {
        sync_hidden_state(profile, &reminders, &sessions);
        return Ok(RemindersDueOutcome {
            events: Vec::new(),
            fired: Vec::new(),
            next_due_at,
        });
    }

    save_reminders_file(profile, &reminders)?;

    with_profile_state(profile, |state| {
        state.snapshot = None;
        prune_expired_undos(state, now);
        for sid in &clear_undo_sessions {
            state.undos.remove(sid);
        }
        refresh_hidden_in_state(state, &reminders, &sessions);
    });

    Ok(RemindersDueOutcome {
        events: notifications,
        fired,
        next_due_at,
    })
}

/// Returns whether `session_id` currently has an open (`pending` or `due`) reminder,
/// matching `ReminderService::hasOpenFor`.
pub(crate) fn has_open_for(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    let Some(reminders) = load_reminders_file(profile)? else {
        return Ok(false);
    };
    Ok(reminders
        .iter()
        .any(|r| r.session_id == session_id && r.status != ReminderStatus::Done))
}

/// Completes a session's open `"due"` reminder with `how: "opened"` (for devices that do not
/// render reminder controls), matching `SessionReminders::opened`.
pub(crate) fn mark_opened(
    profile: &Path,
    session_id: &str,
    now: i64,
) -> Result<(Option<Value>, Vec<Value>), &'static str> {
    let Some(mut reminders) = load_reminders_file(profile)? else {
        return Ok((None, Vec::new()));
    };
    let Some(idx) = reminders
        .iter()
        .position(|r| r.session_id == session_id && r.status == ReminderStatus::Due)
    else {
        return Ok((None, Vec::new()));
    };
    let item = reminders[idx].clone();
    let next = SessionReminder {
        status: ReminderStatus::Done,
        done_at: Some(now),
        how: Some(ReminderHow::Opened),
        updated_at: stamp(Some(&item), now),
        ..item.clone()
    };
    reminders[idx] = next.clone();
    let trimmed = trim_done_reminders(&mut reminders);
    save_reminders_file(profile, &reminders)?;

    with_profile_state(profile, |state| {
        state.snapshot = None;
        prune_expired_undos(state, now);
        state.undos.insert(
            session_id.to_owned(),
            UndoEntry {
                id: next.id.clone(),
                after: next.updated_at,
                before: Some(item),
                expires_at: now.saturating_add(UNDO_MS),
            },
        );
        for (trimmed_id, trimmed_sid) in &trimmed {
            if state
                .undos
                .get(trimmed_sid)
                .is_some_and(|u| &u.id == trimmed_id)
            {
                state.undos.remove(trimmed_sid);
            }
            state.hidden.remove(trimmed_id);
        }
    });

    let mut notifications = Vec::with_capacity(1 + trimmed.len());
    if is_safe_projected(&next) {
        notifications.push(changed_event(&next));
    }
    for (trimmed_id, _) in trimmed {
        notifications.push(removed_event(&trimmed_id));
    }
    Ok((Some(next.to_value()), notifications))
}

/// Removes all persisted reminders for a deleted session, matching `SessionReminders::sessionRemoved`.
pub(crate) fn on_session_removed(
    profile: &Path,
    session_id: &str,
    now: i64,
) -> Result<Vec<Value>, &'static str> {
    let Some(mut reminders) = load_reminders_file(profile)? else {
        with_profile_state(profile, |state| {
            state.undos.remove(session_id);
        });
        return Ok(Vec::new());
    };
    let mut removed_ids = Vec::new();
    reminders.retain(|item| {
        if item.session_id == session_id {
            removed_ids.push(item.id.clone());
            false
        } else {
            true
        }
    });
    if removed_ids.is_empty() {
        with_profile_state(profile, |state| {
            prune_expired_undos(state, now);
            state.undos.remove(session_id);
        });
        return Ok(Vec::new());
    }
    save_reminders_file(profile, &reminders)?;
    with_profile_state(profile, |state| {
        state.snapshot = None;
        prune_expired_undos(state, now);
        state.undos.remove(session_id);
        for id in &removed_ids {
            state.hidden.remove(id);
        }
    });
    Ok(removed_ids.iter().map(|id| removed_event(id)).collect())
}

/// Reconciles reminder visibility after sessions are archived or restored, matching
/// `SessionReminders::sessionsChanged`. Emits `removedId` when archived, `changed` when restored,
/// and immediately fires any restored reminder whose scheduled time passed while archived.
pub(crate) fn on_sessions_changed(
    profile: &Path,
    changed_ids: Option<&[&str]>,
    check_descendants: bool,
    now: i64,
) -> Result<RemindersDueOutcome, &'static str> {
    on_sessions_changed_with_tz(
        profile,
        changed_ids,
        check_descendants,
        now,
        &TzResolver::local(),
    )
}

pub(crate) fn on_sessions_changed_with_tz(
    profile: &Path,
    changed_ids: Option<&[&str]>,
    check_descendants: bool,
    now: i64,
    tz: &TzResolver,
) -> Result<RemindersDueOutcome, &'static str> {
    let sessions = SessionsIndex::load(profile)?;
    if !sessions.file_exists {
        return Ok(RemindersDueOutcome::default());
    }
    let Some(reminders) = load_reminders_file(profile)? else {
        return Ok(RemindersDueOutcome::default());
    };
    if reminders.is_empty() {
        return Ok(RemindersDueOutcome::default());
    }

    let filter: Option<HashSet<&str>> = changed_ids.map(|ids| ids.iter().copied().collect());
    let (mut events, any_restored, was_initialized) = with_profile_state(profile, |state| {
        let mut events = Vec::new();
        let mut any_restored = false;
        let initialized = state.hidden_initialized;
        state.hidden_initialized = true;
        for item in &reminders {
            if !sessions.by_id.contains_key(&item.session_id) {
                continue;
            }
            let hide = sessions.is_archived(&item.session_id);
            if let Some(ref set) = filter
                && !check_descendants
                && !set.contains(item.session_id.as_str())
            {
                if !initialized && hide {
                    state.hidden.insert(item.id.clone());
                }
                continue;
            }
            let was_hidden = state.hidden.contains(&item.id);
            if hide == was_hidden {
                continue;
            }
            state.snapshot = None;
            if hide {
                state.hidden.insert(item.id.clone());
                events.push(removed_event(&item.id));
            } else {
                state.hidden.remove(&item.id);
                if is_safe_projected(item) {
                    events.push(changed_event(item));
                }
                any_restored = true;
            }
        }
        (events, any_restored, initialized)
    });

    if any_restored || (!was_initialized && filter.is_some()) {
        let due_outcome = due_detailed_with_tz(profile, now, tz)?;
        events.extend(due_outcome.events);
        Ok(RemindersDueOutcome {
            events,
            fired: due_outcome.fired,
            next_due_at: due_outcome.next_due_at,
        })
    } else {
        let next_due_at = next_due_with_tz(profile, now, tz)?;
        Ok(RemindersDueOutcome {
            events,
            fired: Vec::new(),
            next_due_at,
        })
    }
}

fn sync_hidden_state(profile: &Path, reminders: &[SessionReminder], sessions: &SessionsIndex) {
    with_profile_state(profile, |state| {
        refresh_hidden_in_state(state, reminders, sessions);
    });
}

fn refresh_hidden_in_state(
    state: &mut ProfileState,
    reminders: &[SessionReminder],
    sessions: &SessionsIndex,
) {
    state.hidden.clear();
    for item in reminders {
        if sessions.is_archived(&item.session_id) {
            state.hidden.insert(item.id.clone());
        }
    }
    state.hidden_initialized = true;
}

/// Read-only helper returning the earliest effective wake epoch ms among pending
/// reminders for active non-archived sessions, clamped to `now` when overdue.
pub(crate) fn next_due(profile: &Path, now: i64) -> Result<Option<i64>, &'static str> {
    next_due_with_tz(profile, now, &TzResolver::local())
}

pub(crate) fn next_due_with_tz(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let sessions = SessionsIndex::load(profile)?;
    if !sessions.file_exists {
        return Ok(None);
    }
    let Some(reminders) = load_reminders_file(profile)? else {
        return Ok(None);
    };
    let mut earliest: Option<i64> = None;
    for item in &reminders {
        if item.status != ReminderStatus::Pending || !sessions.is_active(&item.session_id) {
            continue;
        }
        let effective_at = effective_reminder_at(item, tz)?;
        let clamped = if effective_at <= now {
            now
        } else {
            effective_at
        };
        earliest = Some(match earliest {
            Some(prev) => prev.min(clamped),
            None => clamped,
        });
    }
    Ok(earliest)
}

// ---------------------------------------------------------------------------
// Action handlers
// ---------------------------------------------------------------------------

fn handle_list(
    profile: &Path,
    obj: &Map<String, Value>,
    sessions: &[(String, String)],
    _tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, LIST_KEYS)?;
    let cursor = match obj.get("cursor") {
        None => None,
        Some(v) => Some(parse_id(v)?),
    };

    if let Some(cursor_str) = cursor {
        let (page_items, next_cursor) = with_profile_state(profile, |state| {
            let Some(snap) = state.snapshot.as_mut() else {
                return Err("invalid_request");
            };
            if snap.next_cursor.as_deref() != Some(cursor_str.as_str()) {
                return Err("invalid_request");
            }
            let Some((_, offset_str)) = cursor_str.rsplit_once('.') else {
                return Err("invalid_request");
            };
            let offset: usize = offset_str.parse().map_err(|_| "invalid_request")?;
            if offset == 0
                || offset >= snap.reminders.len()
                || !offset.is_multiple_of(PAGE_SIZE)
                || cursor_str != format!("{}.{offset}", snap.key)
            {
                return Err("invalid_request");
            }
            let end = (offset + PAGE_SIZE).min(snap.reminders.len());
            let slice = snap.reminders[offset..end].to_vec();
            let next = if end < snap.reminders.len() {
                Some(format!("{}.{end}", snap.key))
            } else {
                None
            };
            snap.next_cursor = next.clone();
            if next.is_none() {
                state.snapshot = None;
            }
            Ok((slice, next))
        })?;
        let projected: Vec<Value> = page_items.iter().map(SessionReminder::to_value).collect();
        return Ok((
            json!({
                "action": "list",
                "supported": true,
                "reminders": projected,
                "nextCursor": next_cursor,
            }),
            Vec::new(),
        ));
    }

    let index = SessionsIndex::load(profile)?;
    let authorized: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    let stored = load_reminders_file(profile)?.unwrap_or_default();
    if index.file_exists {
        sync_hidden_state(profile, &stored, &index);
    }

    let mut filtered = Vec::new();
    let mut seen = HashSet::new();
    for item in stored {
        if !is_session_visible(&index, &authorized, &item.session_id) {
            continue;
        }
        if !is_safe_projected(&item) || !seen.insert(item.id.clone()) {
            continue;
        }
        filtered.push(item);
    }

    let (page, next_cursor) = if filtered.len() > PAGE_SIZE {
        let key = new_uuid_v4()?;
        let next = format!("{key}.{PAGE_SIZE}");
        let first_page = filtered[..PAGE_SIZE].to_vec();
        with_profile_state(profile, |state| {
            state.snapshot = Some(ListSnapshot {
                key,
                reminders: filtered,
                next_cursor: Some(next.clone()),
            });
        });
        (first_page, Some(next))
    } else {
        with_profile_state(profile, |state| {
            state.snapshot = None;
        });
        (filtered, None)
    };

    let projected: Vec<Value> = page.iter().map(SessionReminder::to_value).collect();
    Ok((
        json!({
            "action": "list",
            "supported": true,
            "reminders": projected,
            "nextCursor": next_cursor,
        }),
        Vec::new(),
    ))
}

fn handle_set(
    profile: &Path,
    obj: &Map<String, Value>,
    sessions: &[(String, String)],
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, SET_KEYS)?;
    let session_id = parse_id(obj.get("sessionId").ok_or("invalid_request")?)?;
    let raw_at = parse_positive_time(obj.get("at").ok_or("invalid_request")?)?;
    let raw_wall = parse_optional_wall(obj.get("wall"))?;
    let raw_note = parse_optional_note(obj.get("note"))?;
    let req_id = match obj.get("id") {
        None => None,
        Some(v) => Some(parse_id(v)?),
    };
    let expected = parse_optional_expected(obj.get("expected"))?;

    // Resolve pickedMoment (local workspace shares the picker's timezone).
    let (at, picked_wall) = if let Some(ref w) = raw_wall {
        let kept = expected.as_ref().and_then(|opt| opt.as_ref());
        if let Some(exp) = kept
            && wall_of(exp.at, tz)? == *w
        {
            (exp.at, exp.wall.clone())
        } else {
            let civil = parse_once_civil(w).ok_or("invalid_request")?;
            let resolved = resolve_local_wall_time(civil, tz)?.ok_or("invalid_request")?;
            (resolved, Some(w.clone()))
        }
    } else {
        (raw_at, None)
    };

    let index = SessionsIndex::load(profile)?;
    let authorized: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    if index.is_archived(&session_id) {
        return Err("invalid_request");
    }
    if !is_session_visible(&index, &authorized, &session_id) {
        return Err("not_found");
    }

    if at <= now || at > now.saturating_add(MAX_AHEAD_MS) {
        return Err("invalid_request");
    }

    let mut reminders = load_reminders_file(profile)?.unwrap_or_default();
    let open_idx = reminders
        .iter()
        .position(|r| r.session_id == session_id && r.status != ReminderStatus::Done);
    let open = open_idx.map(|i| reminders[i].clone());

    if let Some(ref target_id) = req_id
        && open.as_ref().map(|o| o.id.as_str()) != Some(target_id.as_str())
    {
        return Ok((
            json!({
                "action": "set",
                "ok": false,
                "reason": REMINDER_HANDLED,
            }),
            Vec::new(),
        ));
    }

    if open.is_none() && matches!(&expected, Some(Some(_))) {
        return Ok((
            json!({
                "action": "set",
                "ok": false,
                "reason": REMINDER_HANDLED,
            }),
            Vec::new(),
        ));
    }

    if let Some(ref open_item) = open
        && let Some(ref exp_opt) = expected
    {
        let matches_expected = exp_opt
            .as_ref()
            .is_some_and(|exp| is_expected_reminder(open_item, exp));
        if !matches_expected {
            let mut resp = Map::new();
            resp.insert("action".into(), json!("set"));
            resp.insert("ok".into(), json!(false));
            resp.insert("reason".into(), json!(REMINDER_CHANGED));
            if is_safe_projected(open_item) {
                resp.insert("reminder".into(), open_item.to_value());
            }
            return Ok((Value::Object(resp), Vec::new()));
        }
    }

    let keep_wall = match picked_wall {
        Some(w) if wall_of(at, tz)? == w => Some(w),
        _ => None,
    };
    let note = match raw_note {
        None => open.as_ref().and_then(|o| o.note.clone()),
        Some(raw) => normalize_note(Some(raw.as_str())),
    };
    let id = match &open {
        Some(o) => o.id.clone(),
        None => new_uuid_v4()?,
    };
    let next = SessionReminder {
        id: id.clone(),
        session_id: session_id.clone(),
        at,
        wall: keep_wall,
        note,
        set_at: now,
        updated_at: stamp(open.as_ref(), now),
        status: ReminderStatus::Pending,
        due_at: None,
        done_at: None,
        how: None,
    };

    if let Some(idx) = open_idx {
        reminders[idx] = next.clone();
    } else {
        reminders.push(next.clone());
    }

    save_reminders_file(profile, &reminders)?;

    with_profile_state(profile, |state| {
        state.snapshot = None;
        prune_expired_undos(state, now);
        state.undos.insert(
            session_id,
            UndoEntry {
                id,
                after: next.updated_at,
                before: open,
                expires_at: now.saturating_add(UNDO_MS),
            },
        );
    });

    let notifications = if is_safe_projected(&next) {
        vec![changed_event(&next)]
    } else {
        Vec::new()
    };

    Ok((
        json!({
            "action": "set",
            "ok": true,
            "reminder": next.to_value(),
        }),
        notifications,
    ))
}

fn handle_cancel(
    profile: &Path,
    obj: &Map<String, Value>,
    sessions: &[(String, String)],
    now: i64,
    _tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, REVISION_KEYS)?;
    let session_id = parse_id(obj.get("sessionId").ok_or("invalid_request")?)?;
    let id = parse_id(obj.get("id").ok_or("invalid_request")?)?;
    let updated_at = parse_positive_time(obj.get("updatedAt").ok_or("invalid_request")?)?;

    let index = SessionsIndex::load(profile)?;
    let authorized: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    if !is_session_visible(&index, &authorized, &session_id) {
        return Ok((
            json!({
                "action": "cancel",
                "ok": true,
                "cancelled": Value::Null,
            }),
            Vec::new(),
        ));
    }

    let mut reminders = load_reminders_file(profile)?.unwrap_or_default();
    let open_idx = reminders
        .iter()
        .position(|r| r.session_id == session_id && r.status != ReminderStatus::Done);

    let Some(idx) = open_idx else {
        return Ok((
            json!({
                "action": "cancel",
                "ok": true,
                "cancelled": Value::Null,
            }),
            Vec::new(),
        ));
    };

    let item = reminders[idx].clone();
    if item.id != id || item.updated_at != updated_at {
        return Err("conflict");
    }
    if item.status != ReminderStatus::Pending {
        return Ok((
            json!({
                "action": "cancel",
                "ok": true,
                "cancelled": Value::Null,
            }),
            Vec::new(),
        ));
    }

    let new_updated_at = stamp(Some(&item), now);
    reminders.remove(idx);
    save_reminders_file(profile, &reminders)?;

    with_profile_state(profile, |state| {
        state.snapshot = None;
        prune_expired_undos(state, now);
        state.undos.insert(
            session_id,
            UndoEntry {
                id: item.id.clone(),
                after: new_updated_at,
                before: Some(item.clone()),
                expires_at: now.saturating_add(UNDO_MS),
            },
        );
    });

    Ok((
        json!({
            "action": "cancel",
            "ok": true,
            "cancelled": {
                "id": item.id,
                "updatedAt": new_updated_at,
            },
        }),
        vec![removed_event(&item.id)],
    ))
}

fn handle_complete(
    profile: &Path,
    obj: &Map<String, Value>,
    sessions: &[(String, String)],
    now: i64,
    _tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, COMPLETE_KEYS)?;
    let session_id = parse_id(obj.get("sessionId").ok_or("invalid_request")?)?;
    let id = parse_id(obj.get("id").ok_or("invalid_request")?)?;
    let how_str = obj
        .get("how")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let how = ReminderHow::parse(how_str).ok_or("invalid_request")?;

    let index = SessionsIndex::load(profile)?;
    let authorized: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    if !is_session_visible(&index, &authorized, &session_id) {
        return Err("not_found");
    }

    let mut reminders = load_reminders_file(profile)?.unwrap_or_default();
    let Some(idx) = reminders
        .iter()
        .position(|r| r.id == id && r.session_id == session_id)
    else {
        return Err("not_found");
    };

    let item = reminders[idx].clone();
    if item.status != ReminderStatus::Due {
        return Ok((
            json!({
                "action": "complete",
                "ok": true,
                "reminder": item.to_value(),
            }),
            Vec::new(),
        ));
    }

    let next = SessionReminder {
        status: ReminderStatus::Done,
        done_at: Some(now),
        how: Some(how),
        updated_at: stamp(Some(&item), now),
        ..item.clone()
    };
    reminders[idx] = next.clone();

    let trimmed = trim_done_reminders(&mut reminders);
    save_reminders_file(profile, &reminders)?;

    with_profile_state(profile, |state| {
        state.snapshot = None;
        prune_expired_undos(state, now);
        state.undos.insert(
            session_id,
            UndoEntry {
                id: next.id.clone(),
                after: next.updated_at,
                before: Some(item),
                expires_at: now.saturating_add(UNDO_MS),
            },
        );
        for (trimmed_id, trimmed_sid) in &trimmed {
            if state
                .undos
                .get(trimmed_sid)
                .is_some_and(|u| &u.id == trimmed_id)
            {
                state.undos.remove(trimmed_sid);
            }
            state.hidden.remove(trimmed_id);
        }
    });

    let mut notifications = Vec::with_capacity(1 + trimmed.len());
    if is_safe_projected(&next) {
        notifications.push(changed_event(&next));
    }
    for (trimmed_id, _) in trimmed {
        notifications.push(removed_event(&trimmed_id));
    }

    Ok((
        json!({
            "action": "complete",
            "ok": true,
            "reminder": next.to_value(),
        }),
        notifications,
    ))
}

fn handle_undo(
    profile: &Path,
    obj: &Map<String, Value>,
    sessions: &[(String, String)],
    now: i64,
    _tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, REVISION_KEYS)?;
    let session_id = parse_id(obj.get("sessionId").ok_or("invalid_request")?)?;
    let id = parse_id(obj.get("id").ok_or("invalid_request")?)?;
    let updated_at = parse_positive_time(obj.get("updatedAt").ok_or("invalid_request")?)?;

    let index = SessionsIndex::load(profile)?;
    let authorized: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    let mut reminders = load_reminders_file(profile)?.unwrap_or_default();

    let current_idx = reminders.iter().position(|r| r.id == id);
    let current = current_idx.map(|i| reminders[i].clone());
    let entry = with_profile_state(profile, |state| {
        prune_expired_undos(state, now);
        state.undos.get(&session_id).cloned()
    });

    // Ownership check matches store.ts::undo.
    if let Some(owner_sid) = current.as_ref().map(|c| c.session_id.as_str()).or_else(|| {
        entry
            .as_ref()
            .and_then(|e| e.before.as_ref().map(|b| b.session_id.as_str()))
    }) && owner_sid != session_id
    {
        return Err("not_found");
    }

    let open = reminders
        .iter()
        .find(|r| r.session_id == session_id && r.status != ReminderStatus::Done);
    let session_exists = if index.file_exists {
        index.by_id.contains_key(&session_id)
    } else {
        authorized.contains(session_id.as_str())
    };

    let valid = entry.as_ref().is_some_and(|e| {
        e.id == id
            && e.expires_at > now
            && e.after == updated_at
            && current.as_ref().is_none_or(|c| c.updated_at == updated_at)
            && open.is_none_or(|o| o.id == id)
            && session_exists
    });

    if !valid {
        return Ok((
            json!({
                "action": "undo",
                "ok": false,
                "reminder": Value::Null,
                "reason": REMINDER_HANDLED,
            }),
            Vec::new(),
        ));
    }

    let entry = entry.unwrap();
    let Some(before) = entry.before else {
        if let Some(idx) = current_idx {
            reminders.remove(idx);
            save_reminders_file(profile, &reminders)?;
        }
        with_profile_state(profile, |state| {
            state.snapshot = None;
            state.undos.remove(&session_id);
        });
        return Ok((
            json!({
                "action": "undo",
                "ok": true,
                "reminder": Value::Null,
            }),
            vec![removed_event(&id)],
        ));
    };

    let back = SessionReminder {
        updated_at: now.max(entry.after.saturating_add(1)),
        ..before
    };
    if let Some(idx) = current_idx {
        reminders[idx] = back.clone();
    } else {
        reminders.push(back.clone());
    }
    save_reminders_file(profile, &reminders)?;

    with_profile_state(profile, |state| {
        state.snapshot = None;
        state.undos.remove(&session_id);
    });

    let visible = is_session_visible(&index, &authorized, &session_id);
    if visible {
        let notifications = if is_safe_projected(&back) {
            vec![changed_event(&back)]
        } else {
            Vec::new()
        };
        Ok((
            json!({
                "action": "undo",
                "ok": true,
                "reminder": back.to_value(),
            }),
            notifications,
        ))
    } else {
        Ok((
            json!({
                "action": "undo",
                "ok": true,
                "reminder": Value::Null,
            }),
            Vec::new(),
        ))
    }
}

fn handle_last_reply(
    profile: &Path,
    obj: &Map<String, Value>,
    sessions: &[(String, String)],
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, LAST_REPLY_KEYS)?;
    let session_id = parse_id(obj.get("sessionId").ok_or("invalid_request")?)?;

    let index = SessionsIndex::load(profile)?;
    let authorized: HashSet<&str> = sessions.iter().map(|(id, _)| id.as_str()).collect();
    if !is_session_visible(&index, &authorized, &session_id) {
        return Err("not_found");
    }

    let reply = read_latest_turn_reply(profile, &index, &session_id)?;
    let sanitized = reply.as_deref().and_then(sanitize_last_reply);

    Ok((
        json!({
            "action": "lastReply",
            "sessionId": session_id,
            "supported": true,
            "text": sanitized,
        }),
        Vec::new(),
    ))
}

// ---------------------------------------------------------------------------
// Storage, validation, and thread reply helpers
// ---------------------------------------------------------------------------

fn is_session_visible(index: &SessionsIndex, authorized: &HashSet<&str>, session_id: &str) -> bool {
    if !authorized.contains(session_id) {
        return false;
    }
    if index.file_exists {
        index.is_active(session_id)
    } else {
        true
    }
}

fn load_reminders_file(profile: &Path) -> Result<Option<Vec<SessionReminder>>, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "reminders.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Err("request_failed");
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or("request_failed")?;
    if !(1..=REMINDERS_VERSION).contains(&version) {
        return Err("request_failed");
    }
    let arr = obj
        .get("reminders")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let mut out = Vec::with_capacity(arr.len());
    for raw in arr {
        if let Some(parsed) = parse_stored_reminder(raw) {
            out.push(parsed);
        }
    }
    Ok(Some(out))
}

fn save_reminders_file(profile: &Path, reminders: &[SessionReminder]) -> Result<(), &'static str> {
    let payload = json!({
        "version": REMINDERS_VERSION,
        "reminders": reminders.iter().map(SessionReminder::to_value).collect::<Vec<_>>(),
    });
    write_json_atomic(profile, &["state", "reminders.json"], &payload)
}

fn parse_stored_reminder(raw: &Value) -> Option<SessionReminder> {
    let obj = raw.as_object()?;
    let id = obj.get("id").and_then(Value::as_str)?;
    let session_id = obj.get("sessionId").and_then(Value::as_str)?;
    if id.is_empty()
        || utf16_len(id) > MAX_ID_CHARS
        || session_id.is_empty()
        || utf16_len(session_id) > MAX_ID_CHARS
    {
        return None;
    }
    let at = json_finite_i64(obj.get("at")).filter(|&t| t > 0)?;
    let set_at = json_finite_i64(obj.get("setAt")).filter(|&t| t > 0)?;
    let updated_at = json_finite_i64(obj.get("updatedAt"))
        .filter(|&t| t > 0)
        .unwrap_or(set_at);
    let status = ReminderStatus::parse(obj.get("status").and_then(Value::as_str)?)?;
    let wall = obj
        .get("wall")
        .and_then(Value::as_str)
        .filter(|w| parse_once_civil(w).is_some())
        .map(str::to_owned);
    let note = obj
        .get("note")
        .and_then(Value::as_str)
        .and_then(|n| normalize_note(Some(n)));
    let due_at = json_finite_i64(obj.get("dueAt")).filter(|&t| t > 0);
    let done_at = json_finite_i64(obj.get("doneAt")).filter(|&t| t > 0);
    let how = obj
        .get("how")
        .and_then(Value::as_str)
        .and_then(ReminderHow::parse);
    Some(SessionReminder {
        id: id.to_owned(),
        session_id: session_id.to_owned(),
        at,
        wall,
        note,
        set_at,
        updated_at,
        status,
        due_at,
        done_at,
        how,
    })
}

fn is_safe_projected(item: &SessionReminder) -> bool {
    !has_control_chars(&item.id)
        && !has_control_chars(&item.session_id)
        && item.note.as_deref().is_none_or(|n| !has_control_chars(n))
}

fn changed_event(item: &SessionReminder) -> Value {
    json!({
        "event": "changed",
        "reminder": item.to_value(),
    })
}

fn removed_event(id: &str) -> Value {
    json!({
        "event": "changed",
        "removedId": id,
    })
}

fn stamp(prev: Option<&SessionReminder>, now: i64) -> i64 {
    now.max(prev.map_or(0, |p| p.updated_at).saturating_add(1))
}

fn effective_reminder_at(item: &SessionReminder, tz: &TzResolver) -> Result<i64, &'static str> {
    if let Some(ref wall) = item.wall
        && let Some(civil) = parse_once_civil(wall)
        && let Some(resolved) = resolve_local_wall_time(civil, tz)?
    {
        return Ok(resolved);
    }
    Ok(item.at)
}

fn parse_id(val: &Value) -> Result<String, &'static str> {
    let s = val.as_str().ok_or("invalid_request")?;
    let trimmed = trim_js(s);
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_ID_CHARS || has_control_chars(trimmed) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_positive_time(val: &Value) -> Result<i64, &'static str> {
    json_finite_i64(Some(val))
        .filter(|&t| t > 0)
        .ok_or("invalid_request")
}

fn parse_optional_wall(val: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let s = v.as_str().ok_or("invalid_request")?;
    if parse_once_civil(s).is_none() {
        return Err("invalid_request");
    }
    Ok(Some(s.to_owned()))
}

fn parse_optional_note(val: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let s = v.as_str().ok_or("invalid_request")?;
    if utf16_len(s) > MAX_NOTE_INPUT_CHARS || has_forbidden_reminder_multiline(s) {
        return Err("invalid_request");
    }
    Ok(Some(s.to_owned()))
}

fn parse_optional_expected(
    val: Option<&Value>,
) -> Result<Option<Option<ExpectedReminder>>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(Some(None));
    }
    let obj = v.as_object().ok_or("invalid_request")?;
    check_allowed_keys(obj, EXPECTED_KEYS)?;
    let at = parse_positive_time(obj.get("at").ok_or("invalid_request")?)?;
    let wall = parse_optional_wall(obj.get("wall"))?;
    let note = parse_optional_note(obj.get("note"))?;
    Ok(Some(Some(ExpectedReminder { at, wall, note })))
}

fn normalize_note(note: Option<&str>) -> Option<String> {
    let raw = note?;
    let mut collapsed = String::with_capacity(raw.len().min(MAX_NOTE_CHARS * 2));
    let mut in_space = false;
    for ch in raw.chars() {
        if is_js_whitespace(ch) {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let cut = cut_text(trimmed, MAX_NOTE_CHARS);
    if cut.is_empty() { None } else { Some(cut) }
}

fn is_expected_reminder(item: &SessionReminder, expected: &ExpectedReminder) -> bool {
    let same_time = item.at == expected.at || (item.wall.is_some() && item.wall == expected.wall);
    same_time && item.note == normalize_note(expected.note.as_deref())
}

fn trim_done_reminders(reminders: &mut Vec<SessionReminder>) -> Vec<(String, String)> {
    let mut done_indices: Vec<(usize, i64)> = reminders
        .iter()
        .enumerate()
        .filter(|(_, r)| r.status == ReminderStatus::Done)
        .map(|(i, r)| (i, r.done_at.unwrap_or(0)))
        .collect();
    if done_indices.len() <= MAX_DONE {
        return Vec::new();
    }
    done_indices.sort_by(|a, b| b.1.cmp(&a.1));
    let drop_set: HashSet<usize> = done_indices
        .into_iter()
        .skip(MAX_DONE)
        .map(|(idx, _)| idx)
        .collect();
    let mut removed = Vec::with_capacity(drop_set.len());
    let mut idx = 0usize;
    reminders.retain(|r| {
        let keep = !drop_set.contains(&idx);
        if !keep {
            removed.push((r.id.clone(), r.session_id.clone()));
        }
        idx += 1;
        keep
    });
    removed
}

fn sanitize_last_reply(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '\x00'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f'))
        .collect();
    let trimmed = trim_js(&cleaned);
    if trimmed.is_empty() {
        return None;
    }
    if utf16_len(trimmed) > MAX_LAST_REPLY_CHARS {
        Some(format!("{}…", cut_text(trimmed, MAX_LAST_REPLY_CHARS)))
    } else {
        Some(trimmed.to_owned())
    }
}

fn read_latest_turn_reply(
    profile: &Path,
    index: &SessionsIndex,
    session_id: &str,
) -> Result<Option<String>, &'static str> {
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok(None);
    };
    if !sqlite_table_exists(&conn, "threads")? || !sqlite_table_exists(&conn, "entries")? {
        return Ok(None);
    }

    let head: Option<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT agent_id, acp_session_id FROM threads WHERE session_id = ?1")
            .map_err(|_| "request_failed")?;
        let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
        if let Some(row) = rows.next().map_err(|_| "request_failed")? {
            Some((
                row.get::<_, String>(0).map_err(|_| "request_failed")?,
                row.get::<_, String>(1).map_err(|_| "request_failed")?,
            ))
        } else {
            None
        }
    };
    let Some((agent_id, acp_session_id)) = head else {
        return Ok(None);
    };
    if let Some(rec) = index.by_id.get(session_id)
        && (rec.agent_id.as_deref() != Some(agent_id.as_str())
            || rec.acp_session_id.as_deref() != Some(acp_session_id.as_str()))
    {
        return Ok(None);
    }

    let has_zstd = sqlite_column_exists(&conn, "entries", "json_zstd")?;
    let sql = if has_zstd {
        "SELECT kind, json, json_zstd FROM entries WHERE session_id = ?1 ORDER BY pos DESC"
    } else {
        "SELECT kind, json FROM entries WHERE session_id = ?1 ORDER BY pos DESC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
    let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;

    let mut parts: Vec<String> = Vec::new();
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let kind = row
            .get_ref(0)
            .map_err(|_| "request_failed")?
            .as_str()
            .map_err(|_| "request_failed")?;
        if kind == "agent" {
            let raw = super::super::entries::read_column(row, 1, has_zstd)
                .map_err(|_| "request_failed")?;
            let Some(Value::Object(obj)) = decode_entry_json(&raw)? else {
                continue;
            };
            if let Some(markdown) = obj.get("markdown").and_then(Value::as_str)
                && !trim_js(markdown).is_empty()
            {
                parts.push(markdown.to_owned());
            }
            continue;
        }
        if !parts.is_empty() {
            if kind == "thought" {
                continue;
            }
            break;
        }
        if kind == "user" {
            let raw = super::super::entries::read_column(row, 1, has_zstd)
                .map_err(|_| "request_failed")?;
            let Some(Value::Object(obj)) = decode_entry_json(&raw)? else {
                continue;
            };
            if obj.get("steered") != Some(&Value::Bool(true)) {
                return Ok(None);
            }
        }
    }

    if parts.is_empty() {
        return Ok(None);
    }
    parts.reverse();
    Ok(Some(parts.join("\n\n")))
}
