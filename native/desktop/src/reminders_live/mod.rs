//! Live session reminders state, presets, wire dispatch, conflict/undo transitions,
//! and last-reply preview cache for GPUI `--live` mode (`reminders.*`).
mod modal;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{Context, Entity, Task, Window};
use gpui_component::input::InputState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::{Workbench, ui::Theme};

const MAX_AHEAD_MS: i64 = 5 * 366 * 24 * 60 * 60 * 1_000;
const UNDO_TOAST_LIFETIME: Duration = Duration::from_secs(8);
static NEXT_UNDO_SERIAL: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReminderStatus {
    Pending,
    Due,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReminderHow {
    Opened,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionReminder {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) wall: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    pub(crate) set_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) status: ReminderStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) due_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) done_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) how: Option<ReminderHow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExpectedReminder {
    pub(crate) at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) wall: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
}

impl ExpectedReminder {
    pub(crate) fn from_reminder(item: &SessionReminder) -> Self {
        Self {
            at: item.at,
            wall: item.wall.clone(),
            note: item.note.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReminderPreset {
    Soon,
    Hours,
    Tonight,
    Tomorrow,
}

impl ReminderPreset {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Soon => t.tr("In 30 minutes", "30 分钟后"),
            Self::Hours => t.tr("In 2 hours", "2 小时后"),
            Self::Tonight => t.tr("Tonight", "今晚"),
            Self::Tomorrow => t.tr("Tomorrow", "明天"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PresetTarget {
    pub(crate) preset: ReminderPreset,
    pub(crate) at: i64,
    pub(crate) wall: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LastReplyState {
    Loading,
    Loaded(Option<String>),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReminderRevision {
    pub(crate) session_id: String,
    pub(crate) id: String,
    pub(crate) updated_at: i64,
}

impl SessionReminder {
    pub(crate) fn revision(&self) -> ReminderRevision {
        ReminderRevision {
            session_id: self.session_id.clone(),
            id: self.id.clone(),
            updated_at: self.updated_at,
        }
    }
}

pub(crate) struct UndoToast {
    pub(crate) serial: u64,
    pub(crate) message: String,
    pub(crate) undo: Option<ReminderRevision>,
    _timer: Option<Task<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConflictState {
    pub(crate) remote: SessionReminder,
    pub(crate) user_date: String,
    pub(crate) user_time: String,
    pub(crate) user_note: String,
    pub(crate) adopted_remote: bool,
}

pub(crate) struct ReminderModalState {
    pub(crate) session_id: String,
    pub(crate) session_title: String,
    pub(crate) editing: Option<ReminderRevision>,
    pub(crate) from_due_id: Option<String>,
    pub(crate) expected: Option<ExpectedReminder>,
    pub(crate) kept_at: Option<i64>,
    pub(crate) kept_wall: Option<String>,
    pub(crate) date_input: Entity<InputState>,
    pub(crate) time_input: Entity<InputState>,
    pub(crate) note_input: Entity<InputState>,
    pub(crate) validation_error: Option<String>,
    pub(crate) conflict: Option<ConflictState>,
    pub(crate) handled_notice: bool,
}

#[derive(Default)]
struct PendingList {
    id: usize,
    token: u32,
    items: BTreeMap<String, SessionReminder>,
    cursors: BTreeSet<String>,
    invalidated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActionOp {
    Set {
        session_id: String,
        from_modal: bool,
    },
    Cancel {
        revision: ReminderRevision,
    },
    Complete {
        session_id: String,
        id: String,
        how: ReminderHow,
    },
    Undo {
        session_id: String,
        id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingAction {
    id: usize,
    token: u32,
    op: ActionOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingLastReply {
    id: usize,
    token: u32,
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChangedEvent {
    event: String,
    #[serde(default)]
    reminder: Option<SessionReminder>,
    #[serde(default)]
    removed_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireListResponse {
    supported: bool,
    reminders: Vec<SessionReminder>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSetResponse {
    ok: bool,
    #[serde(default)]
    reminder: Option<SessionReminder>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCancelled {
    id: String,
    updated_at: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCancelResponse {
    ok: bool,
    #[serde(default)]
    cancelled: Option<WireCancelled>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCompleteResponse {
    ok: bool,
    #[serde(default)]
    reminder: Option<SessionReminder>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLastReplyResponse {
    session_id: String,
    supported: bool,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireUndoResponse {
    ok: bool,
    #[serde(default)]
    reminder: Option<SessionReminder>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum ApplyOutcome {
    Ignored,
    NextPage(String),
    Updated {
        toast: Option<(String, Option<ReminderRevision>)>,
        close_modal: bool,
        conflict: Option<SessionReminder>,
        handled_in_modal: bool,
        reload: bool,
    },
}

pub(crate) struct State {
    items: BTreeMap<String, SessionReminder>,
    loaded: bool,
    supported: bool,
    error: Option<String>,
    list_in_flight: Option<PendingList>,
    action_in_flight: Option<PendingAction>,
    last_reply_in_flight: Vec<PendingLastReply>,
    last_replies: HashMap<String, LastReplyState>,
    initial_load_scheduled: Cell<bool>,
    pub(crate) undo_toast: Option<UndoToast>,
    pub(crate) modal: Option<ReminderModalState>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            items: BTreeMap::new(),
            loaded: false,
            supported: true,
            error: None,
            list_in_flight: None,
            action_in_flight: None,
            last_reply_in_flight: Vec::new(),
            last_replies: HashMap::new(),
            initial_load_scheduled: Cell::new(false),
            undo_toast: None,
            modal: None,
        }
    }
}

impl State {
    pub(crate) fn needs_initial_load(&self) -> bool {
        self.supported && !self.loaded && self.list_in_flight.is_none() && self.error.is_none()
    }

    pub(crate) fn supported(&self) -> bool {
        self.supported
    }

    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn loading(&self) -> bool {
        self.list_in_flight.is_some()
    }

    pub(crate) fn busy(&self) -> bool {
        self.action_in_flight.is_some()
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn reminder(&self, id: &str) -> Option<&SessionReminder> {
        self.items.get(id)
    }

    pub(crate) fn open_for_session(&self, session_id: &str) -> Option<&SessionReminder> {
        self.items
            .values()
            .find(|item| item.session_id == session_id && item.status != ReminderStatus::Done)
    }

    pub(crate) fn due_reminders(&self) -> Vec<&SessionReminder> {
        let mut out: Vec<&SessionReminder> = self
            .items
            .values()
            .filter(|item| item.status == ReminderStatus::Due)
            .collect();
        out.sort_by(|a, b| {
            let a_ts = a.due_at.unwrap_or(a.at);
            let b_ts = b.due_at.unwrap_or(b.at);
            b_ts.cmp(&a_ts).then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    pub(crate) fn due_count(&self) -> usize {
        self.items
            .values()
            .filter(|item| item.status == ReminderStatus::Due)
            .count()
    }

    pub(crate) fn pending_reminders(&self) -> Vec<&SessionReminder> {
        let mut out: Vec<&SessionReminder> = self
            .items
            .values()
            .filter(|item| item.status == ReminderStatus::Pending)
            .collect();
        out.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub(crate) fn done_reminders(&self) -> Vec<&SessionReminder> {
        let mut out: Vec<&SessionReminder> = self
            .items
            .values()
            .filter(|item| item.status == ReminderStatus::Done)
            .collect();
        out.sort_by(|a, b| {
            let a_ts = a.done_at.unwrap_or(a.updated_at);
            let b_ts = b.done_at.unwrap_or(b.updated_at);
            b_ts.cmp(&a_ts).then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    pub(crate) fn last_reply_state(&self, session_id: &str) -> Option<&LastReplyState> {
        self.last_replies.get(session_id)
    }

    pub(crate) fn insert_reminder(&mut self, item: SessionReminder) {
        if item.status != ReminderStatus::Done {
            // Keep at most one open reminder per session in local state.
            let sid = item.session_id.clone();
            let id = item.id.clone();
            self.items
                .retain(|k, v| k == &id || v.session_id != sid || v.status == ReminderStatus::Done);
        }
        self.items.insert(item.id.clone(), item);
    }

    pub(crate) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        zh: bool,
        now_ms: i64,
        offset: OffsetAt,
    ) -> ApplyOutcome {
        if token == 0 {
            let Ok(data) = result else {
                return ApplyOutcome::Ignored;
            };
            let Ok(event) = serde_json::from_value::<WireChangedEvent>(data) else {
                return ApplyOutcome::Ignored;
            };
            if event.event == "storageWarning" {
                let message = if zh {
                    "未能保存提醒状态，稍后会自动重试。"
                } else {
                    "Could not save reminders. Will retry shortly."
                };
                return ApplyOutcome::Updated {
                    toast: Some((message.to_owned(), None)),
                    close_modal: false,
                    conflict: None,
                    handled_in_modal: false,
                    reload: false,
                };
            }
            if event.event != "changed" {
                return ApplyOutcome::Ignored;
            }
            let mut changed = false;
            if let Some(removed_id) = event.removed_id {
                self.items.remove(&removed_id);
                changed = true;
            }
            if let Some(reminder) = event.reminder {
                self.insert_reminder(reminder);
                changed = true;
            }
            return if changed {
                if let Some(pending) = &mut self.list_in_flight {
                    pending.invalidated = true;
                }
                ApplyOutcome::Updated {
                    toast: None,
                    close_modal: false,
                    conflict: None,
                    handled_in_modal: false,
                    reload: false,
                }
            } else {
                ApplyOutcome::Ignored
            };
        }

        if let Some(pending) = &self.list_in_flight
            && pending.id == id
            && pending.token == token
        {
            let mut pending = self.list_in_flight.take().unwrap();
            // A push or action can overtake an older snapshot, even on its last page.
            let reload = pending.invalidated
                || (!pending.cursors.is_empty()
                    && matches!(&result, Err(code) if code == "conflict"));
            let mut conflict = None;
            let mut handled_in_modal = false;
            if !reload {
                let page = result.and_then(|data| {
                    serde_json::from_value::<WireListResponse>(data)
                        .map_err(|_| "request_failed".to_owned())
                });
                match page {
                    Ok(resp)
                        if resp.reminders.len() <= 500
                            && (resp.supported
                                || pending.cursors.is_empty() && resp.next_cursor.is_none()) =>
                    {
                        for item in resp.reminders {
                            pending.items.insert(item.id.clone(), item);
                        }
                        if let Some(cursor) = resp.next_cursor {
                            if !cursor.is_empty() && pending.cursors.insert(cursor.clone()) {
                                self.list_in_flight = Some(pending);
                                return ApplyOutcome::NextPage(cursor);
                            }
                            self.error = Some("request_failed".to_owned());
                        } else {
                            self.loaded = true;
                            self.supported = resp.supported;
                            self.error = None;
                            self.items = pending.items;
                            // A stale cancellation reloads the list. Show the latest revision
                            // without losing what the user entered in the still-open dialog.
                            if let Some(revision) =
                                self.modal.as_ref().and_then(|m| m.editing.as_ref())
                            {
                                match self.open_for_session(&revision.session_id) {
                                    Some(current) if current.status == ReminderStatus::Pending => {
                                        if current.revision() != *revision {
                                            conflict = Some(current.clone());
                                        }
                                    }
                                    _ => handled_in_modal = true,
                                }
                            }
                        }
                    }
                    Ok(_) => self.error = Some("request_failed".to_owned()),
                    Err(code) => self.error = Some(code),
                }
            }
            return ApplyOutcome::Updated {
                toast: None,
                close_modal: false,
                conflict,
                handled_in_modal,
                reload,
            };
        }

        if let Some(pos) = self
            .last_reply_in_flight
            .iter()
            .position(|p| p.id == id && p.token == token)
        {
            let pending = self.last_reply_in_flight.remove(pos);
            match result {
                Ok(data) => match serde_json::from_value::<WireLastReplyResponse>(data) {
                    Ok(resp) => {
                        if !resp.supported {
                            self.supported = false;
                        }
                        self.last_replies
                            .insert(resp.session_id, LastReplyState::Loaded(resp.text));
                    }
                    Err(_) => {
                        self.last_replies
                            .insert(pending.session_id, LastReplyState::Failed);
                    }
                },
                Err(_) => {
                    self.last_replies
                        .insert(pending.session_id, LastReplyState::Failed);
                }
            }
            return ApplyOutcome::Updated {
                toast: None,
                close_modal: false,
                conflict: None,
                handled_in_modal: false,
                reload: false,
            };
        }

        if let Some(pending) = &self.action_in_flight
            && pending.id == id
            && pending.token == token
        {
            let pending = self.action_in_flight.take().unwrap();
            if let Some(list) = &mut self.list_in_flight {
                list.invalidated = true;
            }
            return self.apply_action_result(pending.op, result, zh, now_ms, offset);
        }

        ApplyOutcome::Ignored
    }

    fn apply_action_result(
        &mut self,
        op: ActionOp,
        result: Result<Value, String>,
        zh: bool,
        now_ms: i64,
        offset: OffsetAt,
    ) -> ApplyOutcome {
        match op {
            ActionOp::Set {
                session_id: _,
                from_modal,
            } => match result {
                Ok(data) => match serde_json::from_value::<WireSetResponse>(data) {
                    Ok(resp) if resp.ok => {
                        if let Some(reminder) = resp.reminder {
                            let when = format_reminder_time(reminder.at, now_ms, offset, zh);
                            let msg = if zh {
                                format!("{when} 提醒你")
                            } else {
                                format!("Reminder set for {when}")
                            };
                            let undo = reminder.revision();
                            self.insert_reminder(reminder);
                            ApplyOutcome::Updated {
                                toast: Some((msg, Some(undo))),
                                close_modal: from_modal,
                                conflict: None,
                                handled_in_modal: false,
                                reload: false,
                            }
                        } else {
                            ApplyOutcome::Updated {
                                toast: None,
                                close_modal: from_modal,
                                conflict: None,
                                handled_in_modal: false,
                                reload: true,
                            }
                        }
                    }
                    Ok(resp) => match resp.reason.as_deref() {
                        Some("unsupported") => {
                            self.supported = false;
                            ApplyOutcome::Updated {
                                toast: None,
                                close_modal: from_modal,
                                conflict: None,
                                handled_in_modal: false,
                                reload: false,
                            }
                        }
                        Some("reminder_handled") => {
                            let msg = if zh {
                                "这条提醒已经处理过了".to_owned()
                            } else {
                                "This reminder was already handled".to_owned()
                            };
                            ApplyOutcome::Updated {
                                toast: (!from_modal).then_some((msg, None)),
                                close_modal: false,
                                conflict: None,
                                handled_in_modal: from_modal,
                                reload: true,
                            }
                        }
                        Some("reminder_changed") => {
                            let remote = resp.reminder;
                            if let Some(ref item) = remote {
                                self.insert_reminder(item.clone());
                            }
                            let toast = if !from_modal {
                                let msg = if let Some(ref item) = remote {
                                    let when = format_reminder_time(item.at, now_ms, offset, zh);
                                    if zh {
                                        format!(
                                            "在别的设备上改过：现在定在{when}，再选一次才会替换。"
                                        )
                                    } else {
                                        format!(
                                            "Changed on another device: now set for {when}. Pick again to replace it."
                                        )
                                    }
                                } else if zh {
                                    "这条提醒在别的设备上改过".to_owned()
                                } else {
                                    "This reminder was changed on another device".to_owned()
                                };
                                Some((msg, None))
                            } else {
                                None
                            };
                            let reload = remote.is_none();
                            ApplyOutcome::Updated {
                                toast,
                                close_modal: false,
                                conflict: if from_modal { remote } else { None },
                                handled_in_modal: false,
                                reload,
                            }
                        }
                        _ => ApplyOutcome::Updated {
                            toast: None,
                            close_modal: false,
                            conflict: None,
                            handled_in_modal: false,
                            reload: false,
                        },
                    },
                    Err(_) => ApplyOutcome::Updated {
                        toast: None,
                        close_modal: false,
                        conflict: None,
                        handled_in_modal: false,
                        reload: false,
                    },
                },
                Err(code) => {
                    let msg = error_label(&code, zh).to_owned();
                    ApplyOutcome::Updated {
                        toast: Some((msg, None)),
                        close_modal: false,
                        conflict: None,
                        handled_in_modal: false,
                        reload: false,
                    }
                }
            },
            ActionOp::Cancel { revision } => match result {
                Ok(data) => match serde_json::from_value::<WireCancelResponse>(data) {
                    Ok(WireCancelResponse {
                        ok: true,
                        cancelled: Some(cancelled),
                        ..
                    }) if cancelled.id == revision.id
                        && cancelled.updated_at > revision.updated_at =>
                    {
                        if self.items.get(&revision.id).is_some_and(|item| {
                            item.session_id == revision.session_id
                                && item.updated_at == revision.updated_at
                        }) {
                            self.items.remove(&revision.id);
                        }
                        let close_modal = self
                            .modal
                            .as_ref()
                            .is_some_and(|m| m.editing.as_ref() == Some(&revision));
                        let undo = ReminderRevision {
                            updated_at: cancelled.updated_at,
                            ..revision
                        };
                        let msg = if zh {
                            "已取消提醒".to_owned()
                        } else {
                            "Reminder canceled".to_owned()
                        };
                        ApplyOutcome::Updated {
                            toast: Some((msg, Some(undo))),
                            close_modal,
                            conflict: None,
                            handled_in_modal: false,
                            reload: false,
                        }
                    }
                    Ok(resp) if resp.reason.as_deref() == Some("unsupported") => {
                        self.supported = false;
                        ApplyOutcome::Updated {
                            toast: None,
                            close_modal: true,
                            conflict: None,
                            handled_in_modal: false,
                            reload: false,
                        }
                    }
                    _ => ApplyOutcome::Updated {
                        toast: None,
                        close_modal: false,
                        conflict: None,
                        handled_in_modal: false,
                        reload: true,
                    },
                },
                Err(code) => ApplyOutcome::Updated {
                    toast: Some((error_label(&code, zh).to_owned(), None)),
                    close_modal: false,
                    conflict: None,
                    handled_in_modal: false,
                    reload: matches!(code.as_str(), "conflict" | "not_found"),
                },
            },
            ActionOp::Complete { how, .. } => match result {
                Ok(data) => match serde_json::from_value::<WireCompleteResponse>(data) {
                    Ok(resp) if resp.ok => {
                        if let Some(reminder) = resp.reminder {
                            let undo = (how == ReminderHow::Done).then(|| reminder.revision());
                            self.insert_reminder(reminder);
                            let toast = (how == ReminderHow::Done).then(|| {
                                let msg = if zh {
                                    "提醒已完成".to_owned()
                                } else {
                                    "Reminder done".to_owned()
                                };
                                (msg, undo)
                            });
                            ApplyOutcome::Updated {
                                toast,
                                close_modal: false,
                                conflict: None,
                                handled_in_modal: false,
                                reload: false,
                            }
                        } else {
                            ApplyOutcome::Updated {
                                toast: None,
                                close_modal: false,
                                conflict: None,
                                handled_in_modal: false,
                                reload: true,
                            }
                        }
                    }
                    Ok(resp) if resp.reason.as_deref() == Some("unsupported") => {
                        self.supported = false;
                        ApplyOutcome::Updated {
                            toast: None,
                            close_modal: false,
                            conflict: None,
                            handled_in_modal: false,
                            reload: false,
                        }
                    }
                    _ => ApplyOutcome::Updated {
                        toast: None,
                        close_modal: false,
                        conflict: None,
                        handled_in_modal: false,
                        reload: true,
                    },
                },
                Err(code) => ApplyOutcome::Updated {
                    toast: Some((error_label(&code, zh).to_owned(), None)),
                    close_modal: false,
                    conflict: None,
                    handled_in_modal: false,
                    reload: false,
                },
            },
            ActionOp::Undo { id, .. } => match result {
                Ok(data) => match serde_json::from_value::<WireUndoResponse>(data) {
                    Ok(resp) if resp.ok => {
                        if let Some(reminder) = resp.reminder {
                            self.insert_reminder(reminder);
                        } else {
                            self.items.remove(&id);
                        }
                        self.undo_toast = None;
                        ApplyOutcome::Updated {
                            toast: None,
                            close_modal: false,
                            conflict: None,
                            handled_in_modal: false,
                            reload: false,
                        }
                    }
                    Ok(resp) if resp.reason.as_deref() == Some("reminder_handled") => {
                        self.undo_toast = None;
                        let msg = if zh {
                            "这条提醒已经处理过了".to_owned()
                        } else {
                            "This reminder was already handled".to_owned()
                        };
                        ApplyOutcome::Updated {
                            toast: Some((msg, None)),
                            close_modal: false,
                            conflict: None,
                            handled_in_modal: false,
                            reload: true,
                        }
                    }
                    Ok(resp) if resp.reason.as_deref() == Some("unsupported") => {
                        self.supported = false;
                        self.undo_toast = None;
                        ApplyOutcome::Updated {
                            toast: None,
                            close_modal: false,
                            conflict: None,
                            handled_in_modal: false,
                            reload: false,
                        }
                    }
                    _ => ApplyOutcome::Updated {
                        toast: None,
                        close_modal: false,
                        conflict: None,
                        handled_in_modal: false,
                        reload: true,
                    },
                },
                Err(code) => ApplyOutcome::Updated {
                    toast: Some((error_label(&code, zh).to_owned(), None)),
                    close_modal: false,
                    conflict: None,
                    handled_in_modal: false,
                    reload: false,
                },
            },
        }
    }
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}

pub(crate) type OffsetAt = fn(OffsetDateTime) -> UtcOffset;

pub(crate) fn local_offset_at(utc: OffsetDateTime) -> UtcOffset {
    UtcOffset::local_offset_at(utc)
        .or_else(|_| UtcOffset::current_local_offset())
        .unwrap_or(UtcOffset::UTC)
}

// Use the pre-transition offset for the earlier occurrence of a repeated minute. A missing
// minute advances by the gap, as in the host's wallTime.
fn local_moment(wall: PrimitiveDateTime, offset: OffsetAt) -> OffsetDateTime {
    let utc = wall.assume_utc();
    let before = offset(utc.saturating_sub(time::Duration::DAY));
    let first = wall.assume_offset(before);
    let actual = offset(first);
    if actual == before {
        return first;
    }
    let adjusted = wall.assume_offset(actual);
    if offset(adjusted) == actual {
        adjusted
    } else {
        first.to_offset(actual)
    }
}

pub(crate) fn wall_of(ms: i64, offset: OffsetAt) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return String::new();
    };
    let local = utc.to_offset(offset(utc));
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}",
        local.year(),
        local.month() as u8,
        local.day(),
        local.hour(),
        local.minute()
    )
}

pub(crate) fn split_wall(wall: &str) -> Option<(String, String)> {
    let (date, time) = wall.split_once('T')?;
    if date.len() != 10 || time.len() != 5 {
        return None;
    }
    Some((date.to_owned(), time.to_owned()))
}

pub(crate) fn parse_wall_time(wall: &str, offset: OffsetAt) -> Option<i64> {
    let (date_str, time_str) = wall.split_once('T')?;
    let mut d = date_str.split('-');
    let year: i32 = d.next()?.parse().ok()?;
    let month_num: u8 = d.next()?.parse().ok()?;
    let day: u8 = d.next()?.parse().ok()?;
    if d.next().is_some() {
        return None;
    }
    let mut t = time_str.split(':');
    let hour: u8 = t.next()?.parse().ok()?;
    let minute: u8 = t.next()?.parse().ok()?;
    if t.next().is_some() {
        return None;
    }
    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time = Time::from_hms(hour, minute, 0).ok()?;
    let dt = local_moment(PrimitiveDateTime::new(date, time), offset);
    Some(dt.unix_timestamp() * 1_000)
}

pub(crate) fn preset_target(
    preset: ReminderPreset,
    now_ms: i64,
    offset: OffsetAt,
) -> Option<PresetTarget> {
    match preset {
        ReminderPreset::Soon => Some(PresetTarget {
            preset,
            at: now_ms.saturating_add(30 * 60 * 1_000),
            wall: None,
        }),
        ReminderPreset::Hours => Some(PresetTarget {
            preset,
            at: now_ms.saturating_add(2 * 60 * 60 * 1_000),
            wall: None,
        }),
        ReminderPreset::Tonight => {
            let utc =
                OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000).ok()?;
            let local = utc.to_offset(offset(utc));
            let tonight_time = Time::from_hms(20, 0, 0).ok()?;
            let dt = local_moment(PrimitiveDateTime::new(local.date(), tonight_time), offset);
            let at = dt.unix_timestamp() * 1_000;
            // Only offer "Tonight" when 20:00 is at least 15 minutes ahead.
            if at <= now_ms.saturating_add(15 * 60 * 1_000) {
                return None;
            }
            Some(PresetTarget {
                preset,
                at,
                wall: Some(wall_of(at, offset)),
            })
        }
        ReminderPreset::Tomorrow => {
            let utc =
                OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000).ok()?;
            let local = utc.to_offset(offset(utc));
            let tomorrow_date = local.date().next_day()?;
            let morning_time = Time::from_hms(9, 0, 0).ok()?;
            let dt = local_moment(PrimitiveDateTime::new(tomorrow_date, morning_time), offset);
            let at = dt.unix_timestamp() * 1_000;
            Some(PresetTarget {
                preset,
                at,
                wall: Some(wall_of(at, offset)),
            })
        }
    }
}

pub(crate) fn available_presets(now_ms: i64, offset: OffsetAt) -> Vec<PresetTarget> {
    [
        ReminderPreset::Soon,
        ReminderPreset::Hours,
        ReminderPreset::Tonight,
        ReminderPreset::Tomorrow,
    ]
    .into_iter()
    .filter_map(|preset| preset_target(preset, now_ms, offset))
    .collect()
}

pub(crate) fn format_short_clock(ms: i64, offset: OffsetAt) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return String::new();
    };
    let local = utc.to_offset(offset(utc));
    format!("{:02}:{:02}", local.hour(), local.minute())
}

pub(crate) fn format_reminder_time(ms: i64, now_ms: i64, offset: OffsetAt, zh: bool) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return String::new();
    };
    let Ok(now_utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000)
    else {
        return String::new();
    };
    let local = utc.to_offset(offset(utc));
    let now_local = now_utc.to_offset(offset(now_utc));
    let clock = format!("{:02}:{:02}", local.hour(), local.minute());
    let target_date = local.date();
    let today = now_local.date();
    if target_date == today {
        if zh {
            format!("今天 {clock}")
        } else {
            format!("today, {clock}")
        }
    } else if Some(target_date) == today.next_day() {
        if zh {
            format!("明天 {clock}")
        } else {
            format!("tomorrow, {clock}")
        }
    } else if Some(target_date) == today.previous_day() {
        if zh {
            format!("昨天 {clock}")
        } else {
            format!("yesterday, {clock}")
        }
    } else if zh {
        format!("{}月{}日 {clock}", local.month() as u8, local.day())
    } else {
        let month_name = match local.month() {
            Month::January => "Jan",
            Month::February => "Feb",
            Month::March => "Mar",
            Month::April => "Apr",
            Month::May => "May",
            Month::June => "Jun",
            Month::July => "Jul",
            Month::August => "Aug",
            Month::September => "Sep",
            Month::October => "Oct",
            Month::November => "Nov",
            Month::December => "Dec",
        };
        format!("{month_name} {}, {clock}", local.day())
    }
}

pub(crate) fn format_relative_ago(ms: i64, now_ms: i64, zh: bool) -> String {
    let delta_secs = now_ms.saturating_sub(ms) / 1_000;
    if delta_secs < 60 {
        return if zh { "刚刚" } else { "just now" }.to_owned();
    }
    let mins = delta_secs / 60;
    if mins < 60 {
        return if zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        };
    }
    let days = hours / 24;
    if zh {
        format!("{days} 天前")
    } else {
        format!("{days}d ago")
    }
}

pub(crate) fn error_label(code: &str, zh: bool) -> &'static str {
    match (code, zh) {
        ("not_found", false) => "This reminder is gone.",
        ("not_found", true) => "这条提醒已经没了。",
        ("conflict", false) => "This reminder was changed on another device.",
        ("conflict", true) => "这条提醒在别的设备上改过。",
        ("unsupported_version", false) => "Update the paired host to cancel this reminder.",
        ("unsupported_version", true) => "请更新配对主机后再取消这条提醒。",
        ("invalid_request", false) => "Please choose a valid future time.",
        ("invalid_request", true) => "请选择有效的未来时间。",
        ("operation_restricted", false) => "Reminders are not available in this workspace.",
        ("operation_restricted", true) => "当前工作区暂不支持提醒功能。",
        (_, false) => "Could not update reminder.",
        (_, true) => "更新提醒失败。",
    }
}

impl Workbench {
    pub(crate) fn schedule_live_reminders_initial_load(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.needs_initial_load()
            || self.live_reminders.initial_load_scheduled.replace(true)
        {
            return;
        }
        let view = cx.weak_entity();
        window.on_next_frame(move |_, cx| {
            let _ = view.update(cx, |app, cx| {
                app.live_reminders.initial_load_scheduled.set(false);
                app.ensure_live_reminders_loaded(cx);
            });
        });
    }

    pub(crate) fn ensure_live_reminders_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.needs_initial_load()
        {
            return;
        }
        self.request_live_reminders_list(cx);
    }

    pub(crate) fn refresh_live_reminders(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_reminders.supported() {
            return;
        }
        self.live_reminders.error = None;
        self.request_live_reminders_list(cx);
    }

    fn request_live_reminders_list(&mut self, cx: &mut Context<Self>) {
        self.live_reminders.list_in_flight = Some(PendingList::default());
        self.request_live_reminders_page(None, cx);
    }

    fn request_live_reminders_page(&mut self, cursor: Option<String>, cx: &mut Context<Self>) {
        let id = self.active;
        let mut payload = json!({ "action": "list" });
        if let Some(cursor) = cursor {
            payload["cursor"] = Value::String(cursor);
        }
        if let Some(token) = self.send_service("reminders", id, payload, cx) {
            if let Some(list) = &mut self.live_reminders.list_in_flight {
                list.id = id;
                list.token = token;
            }
        } else {
            self.live_reminders.list_in_flight = None;
            self.live_reminders.error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn set_session_reminder_preset(
        &mut self,
        session_id: String,
        preset: ReminderPreset,
        from_due_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.supported()
            || self.live_reminders.busy()
        {
            return;
        }
        let now_ms = now_millis();
        let offset = local_offset_at;
        let Some(target) = preset_target(preset, now_ms, offset) else {
            return;
        };
        let expected = self
            .live_reminders
            .open_for_session(&session_id)
            .map(ExpectedReminder::from_reminder);
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("set"));
        payload.insert("sessionId".into(), json!(session_id));
        payload.insert("at".into(), json!(target.at));
        if let Some(wall) = target.wall {
            payload.insert("wall".into(), json!(wall));
        }
        if let Some(due_id) = from_due_id {
            payload.insert("id".into(), json!(due_id));
        }
        if let Some(exp) = expected {
            if let Ok(v) = serde_json::to_value(exp) {
                payload.insert("expected".into(), v);
            }
        } else {
            payload.insert("expected".into(), Value::Null);
        }
        let id = self.active;
        if let Some(token) = self.send_service("reminders", id, Value::Object(payload), cx) {
            self.live_reminders.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Set {
                    session_id,
                    from_modal: false,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn cancel_session_reminder(
        &mut self,
        revision: ReminderRevision,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.supported()
            || self.live_reminders.busy()
        {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "cancel",
            "sessionId": revision.session_id,
            "id": revision.id,
            "updatedAt": revision.updated_at,
        });
        if let Some(token) = self.send_service("reminders", id, payload, cx) {
            self.live_reminders.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Cancel { revision },
            });
            cx.notify();
        }
    }

    pub(crate) fn complete_session_reminder(
        &mut self,
        session_id: String,
        reminder_id: String,
        how: ReminderHow,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.supported()
            || self.live_reminders.busy()
        {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "complete",
            "sessionId": session_id,
            "id": reminder_id,
            "how": how,
        });
        if let Some(token) = self.send_service("reminders", id, payload, cx) {
            self.live_reminders.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Complete {
                    session_id,
                    id: reminder_id,
                    how,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn undo_session_reminder(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.supported()
            || self.live_reminders.busy()
        {
            return;
        }
        let Some(undo) = self
            .live_reminders
            .undo_toast
            .as_ref()
            .and_then(|t| t.undo.clone())
        else {
            return;
        };
        let id = self.active;
        let payload = json!({
            "action": "undo",
            "sessionId": undo.session_id,
            "id": undo.id,
            "updatedAt": undo.updated_at,
        });
        if let Some(token) = self.send_service("reminders", id, payload, cx) {
            self.live_reminders.action_in_flight = Some(PendingAction {
                id,
                token,
                op: ActionOp::Undo {
                    session_id: undo.session_id,
                    id: undo.id,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn ensure_reminder_last_reply(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_reminders.supported()
            || self.live_reminders.last_replies.contains_key(session_id)
        {
            return;
        }
        let id = self.active;
        let sid = session_id.to_owned();
        let payload = json!({
            "action": "lastReply",
            "sessionId": sid,
        });
        if let Some(token) = self.send_service("reminders", id, payload, cx) {
            self.live_reminders
                .last_replies
                .insert(sid.clone(), LastReplyState::Loading);
            self.live_reminders
                .last_reply_in_flight
                .push(PendingLastReply {
                    id,
                    token,
                    session_id: sid,
                });
        }
    }

    pub(crate) fn show_reminder_toast(
        &mut self,
        message: String,
        undo: Option<ReminderRevision>,
        cx: &mut Context<Self>,
    ) {
        let serial = NEXT_UNDO_SERIAL.fetch_add(1, Ordering::Relaxed);
        let timer = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(UNDO_TOAST_LIFETIME).await;
            let _ = view.update(cx, |app, cx| {
                if app
                    .live_reminders
                    .undo_toast
                    .as_ref()
                    .is_some_and(|toast| toast.serial == serial)
                {
                    app.live_reminders.undo_toast = None;
                    cx.notify();
                }
            });
        });
        self.live_reminders.undo_toast = Some(UndoToast {
            serial,
            message,
            undo,
            _timer: Some(timer),
        });
    }

    pub(crate) fn dismiss_reminder_toast(&mut self, cx: &mut Context<Self>) {
        self.live_reminders.undo_toast = None;
        cx.notify();
    }

    pub(crate) fn open_reminder_session(
        &mut self,
        session_id: &str,
        due_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(rid) = due_id {
            self.complete_session_reminder(
                session_id.to_owned(),
                rid.to_owned(),
                ReminderHow::Opened,
                cx,
            );
        }
        self.open_inbox_session(session_id, window, cx);
    }

    pub(crate) fn receive_reminders(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let zh = self.theme.zh;
        let now_ms = now_millis();
        let offset = local_offset_at;
        let outcome = self
            .live_reminders
            .apply_response(id, token, result, zh, now_ms, offset);
        if let ApplyOutcome::NextPage(cursor) = outcome {
            self.request_live_reminders_page(Some(cursor), cx);
            return;
        }
        let ApplyOutcome::Updated {
            toast,
            close_modal,
            conflict,
            handled_in_modal,
            reload,
        } = outcome
        else {
            return;
        };

        if close_modal {
            self.live_reminders.modal = None;
        }
        if handled_in_modal && let Some(modal) = self.live_reminders.modal.as_mut() {
            modal.handled_notice = true;
            modal.editing = None;
            modal.conflict = None;
        }
        if let Some(remote) = conflict {
            self.apply_modal_conflict(remote, window, cx);
        }
        if let Some((message, undo)) = toast {
            self.show_reminder_toast(message, undo, cx);
        }
        if reload && self.services_ready() && self.live_reminders.supported() {
            self.request_live_reminders_list(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_reminder(id: &str, session_id: &str, status: ReminderStatus) -> SessionReminder {
        SessionReminder {
            id: id.to_owned(),
            session_id: session_id.to_owned(),
            at: 1_900_000_000_000,
            wall: Some("2030-03-18T12:00".to_owned()),
            note: Some("Check PR".to_owned()),
            set_at: 1_800_000_000_000,
            updated_at: 1_800_000_000_000,
            status,
            due_at: (status == ReminderStatus::Due).then_some(1_800_000_010_000),
            done_at: (status == ReminderStatus::Done).then_some(1_800_000_020_000),
            how: (status == ReminderStatus::Done).then_some(ReminderHow::Done),
        }
    }

    #[test]
    fn wall_time_roundtrip_and_invalid_calendar_rejection() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        let ms = parse_wall_time("2026-06-15T14:35", utc).expect("valid date");
        assert_eq!(wall_of(ms, utc), "2026-06-15T14:35");
        assert_eq!(
            split_wall("2026-06-15T14:35"),
            Some(("2026-06-15".into(), "14:35".into()))
        );

        // Invalid calendar dates (Feb 30, month 13, hour 25) must be rejected.
        assert_eq!(parse_wall_time("2026-02-30T09:00", utc), None);
        assert_eq!(parse_wall_time("2026-13-01T09:00", utc), None);
        assert_eq!(parse_wall_time("2026-06-15T25:00", utc), None);
        assert_eq!(parse_wall_time("not-a-wall", utc), None);
    }

    #[test]
    fn calendar_targets_and_labels_use_the_offset_at_the_target() {
        fn new_york(utc: OffsetDateTime) -> UtcOffset {
            let daylight = (1_772_953_200..1_793_512_800).contains(&utc.unix_timestamp());
            UtcOffset::from_hms(if daylight { -4 } else { -5 }, 0, 0).unwrap()
        }
        for (today, wall, expected) in [
            ("2026-03-07T12:00", "2026-03-08T09:00", "2026-03-08T13:00"),
            ("2026-10-31T12:00", "2026-11-01T09:00", "2026-11-01T14:00"),
        ] {
            let now = parse_wall_time(today, new_york).unwrap();
            let target = preset_target(ReminderPreset::Tomorrow, now, new_york).unwrap();
            assert_eq!(target.wall.as_deref(), Some(wall));
            assert_eq!(
                target.at,
                parse_wall_time(expected, |_| UtcOffset::UTC).unwrap()
            );
            assert_eq!(target.at, parse_wall_time(wall, new_york).unwrap());
            assert_eq!(
                format_reminder_time(target.at, now, new_york, false),
                "tomorrow, 09:00"
            );
            assert_eq!(format_short_clock(target.at, new_york), "09:00");
        }
        for (wall, expected) in [
            ("2026-03-08T02:30", "2026-03-08T07:30"),
            ("2026-11-01T01:30", "2026-11-01T05:30"),
        ] {
            assert_eq!(
                parse_wall_time(wall, new_york),
                parse_wall_time(expected, |_| UtcOffset::UTC)
            );
        }
    }

    #[test]
    fn presets_compute_relative_and_wall_targets_and_skip_past_tonight() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        // 10:00 UTC -> Tonight (20:00) is available.
        let morning = parse_wall_time("2026-06-15T10:00", utc).unwrap();
        let morning_presets = available_presets(morning, utc);
        assert_eq!(morning_presets.len(), 4);
        assert_eq!(morning_presets[0].preset, ReminderPreset::Soon);
        assert_eq!(morning_presets[0].at, morning + 30 * 60 * 1_000);
        assert_eq!(morning_presets[1].preset, ReminderPreset::Hours);
        assert_eq!(morning_presets[1].at, morning + 2 * 3_600 * 1_000);
        assert_eq!(morning_presets[2].preset, ReminderPreset::Tonight);
        assert_eq!(morning_presets[2].wall.as_deref(), Some("2026-06-15T20:00"));
        assert_eq!(morning_presets[3].preset, ReminderPreset::Tomorrow);
        assert_eq!(morning_presets[3].wall.as_deref(), Some("2026-06-16T09:00"));

        // 19:50 UTC -> Tonight (20:00) is within 15m so skipped; Tomorrow still 09:00.
        let evening = parse_wall_time("2026-06-15T19:50", utc).unwrap();
        let evening_presets = available_presets(evening, utc);
        assert_eq!(evening_presets.len(), 3);
        assert!(
            evening_presets
                .iter()
                .all(|p| p.preset != ReminderPreset::Tonight)
        );
        assert_eq!(evening_presets[2].wall.as_deref(), Some("2026-06-16T09:00"));
    }

    #[test]
    fn list_commits_all_pages_together_and_keeps_pushes_during_reload() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        let mut state = State::default();
        let previous = sample_reminder("old", "s", ReminderStatus::Pending);
        state.insert_reminder(previous.clone());
        let page: Vec<_> = (0..500)
            .map(|n| sample_reminder(&format!("r{n}"), &format!("s{n}"), ReminderStatus::Pending))
            .collect();
        let first = json!({"supported":true,"reminders":page,"nextCursor":"more"});
        let last = json!({"supported":true,"reminders":[sample_reminder("r500", "s500", ReminderStatus::Pending)]});
        let start = |state: &mut State| {
            state.list_in_flight = Some(PendingList {
                token: 1,
                ..Default::default()
            });
            assert_eq!(
                state.apply_response(0, 1, Ok(first.clone()), false, 0, utc),
                ApplyOutcome::NextPage("more".into())
            );
            assert_eq!(state.items.len(), 1);
            assert!(state.reminder("old").is_some());
            state.list_in_flight.as_mut().unwrap().token = 2;
        };
        start(&mut state);
        state.apply_response(0, 2, Err("request_failed".into()), false, 0, utc);
        assert_eq!(state.reminder("old"), Some(&previous));
        assert!(!state.loaded());
        start(&mut state);
        let updated = SessionReminder {
            note: Some("new".into()),
            ..previous
        };
        state.apply_response(
            0,
            0,
            Ok(json!({"event":"changed","reminder":updated})),
            false,
            0,
            utc,
        );
        assert!(matches!(
            state.apply_response(0, 2, Ok(last.clone()), false, 0, utc),
            ApplyOutcome::Updated { reload: true, .. }
        ));
        assert_eq!(state.reminder("old"), Some(&updated));
        start(&mut state);
        state.apply_response(0, 2, Ok(last), false, 0, utc);
        assert!(state.loaded());
        assert_eq!(state.pending_reminders().len(), 501);
        assert!(state.reminder("old").is_none());
        assert!(state.reminder("r500").is_some());
    }

    #[test]
    fn stale_cancel_reloads_without_removing_the_newer_revision() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        let old = sample_reminder("r", "s", ReminderStatus::Pending);
        let current = SessionReminder {
            updated_at: old.updated_at + 2,
            ..old.clone()
        };
        let mut state = State::default();
        state.insert_reminder(current.clone());
        let cancel = PendingAction {
            id: 0,
            token: 1,
            op: ActionOp::Cancel {
                revision: old.revision(),
            },
        };
        state.action_in_flight = Some(cancel.clone());
        assert!(matches!(
            state.apply_response(0, 1, Err("conflict".into()), true, 0, utc),
            ApplyOutcome::Updated {
                reload: true,
                toast: Some((_, None)),
                ..
            }
        ));
        assert_eq!(state.reminder("r"), Some(&current));
        state.action_in_flight = Some(cancel);
        state.apply_response(
            0,
            1,
            Ok(json!({"ok":true,"cancelled":{"id":"r","updatedAt":old.updated_at+1}})),
            false,
            0,
            utc,
        );
        assert_eq!(state.reminder("r"), Some(&current));
        assert!(matches!(
            state.apply_response(0, 0, Ok(json!({"event":"storageWarning"})), false, 0, utc),
            ApplyOutcome::Updated {
                toast: Some((_, None)),
                ..
            }
        ));
        assert_eq!(state.reminder("r"), Some(&current));
    }

    #[test]
    fn list_push_events_and_unsupported_degradation_update_state() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        let now = parse_wall_time("2026-06-15T10:00", utc).unwrap();
        let mut state = State::default();
        assert!(state.needs_initial_load());

        state.list_in_flight = Some(PendingList {
            token: 1,
            ..Default::default()
        });
        let outcome = state.apply_response(
            0,
            1,
            Ok(json!({
                "action": "list",
                "supported": true,
                "reminders": [
                    sample_reminder("r1", "s1", ReminderStatus::Pending),
                    sample_reminder("r2", "s2", ReminderStatus::Due),
                    sample_reminder("r3", "s3", ReminderStatus::Done),
                ]
            })),
            false,
            now,
            utc,
        );
        assert!(matches!(outcome, ApplyOutcome::Updated { .. }));
        assert!(state.loaded());
        assert!(state.supported());
        assert_eq!(state.due_count(), 1);
        assert_eq!(state.pending_reminders().len(), 1);
        assert_eq!(state.done_reminders().len(), 1);
        assert_eq!(
            state.open_for_session("s1").map(|r| r.id.as_str()),
            Some("r1")
        );
        assert_eq!(state.open_for_session("s3"), None);

        // Push event updates an item and removes another.
        let pushed_due = sample_reminder("r1", "s1", ReminderStatus::Due);
        state.apply_response(
            0,
            0,
            Ok(json!({ "event": "changed", "reminder": pushed_due })),
            false,
            now,
            utc,
        );
        assert_eq!(state.due_count(), 2);

        state.apply_response(
            0,
            0,
            Ok(json!({ "event": "changed", "removedId": "r2" })),
            false,
            now,
            utc,
        );
        assert_eq!(state.due_count(), 1);
        assert!(state.reminder("r2").is_none());

        // Older remote host reporting supported: false disables reminder UI cleanly.
        let mut old_state = State {
            list_in_flight: Some(PendingList {
                token: 2,
                ..Default::default()
            }),
            ..State::default()
        };
        old_state.apply_response(
            0,
            2,
            Ok(json!({ "action": "list", "supported": false, "reminders": [] })),
            false,
            now,
            utc,
        );
        assert!(old_state.loaded());
        assert!(!old_state.supported());
        assert!(!old_state.needs_initial_load());
    }

    #[test]
    fn set_conflicts_cancel_and_undo_transitions() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        let now = parse_wall_time("2026-06-15T10:00", utc).unwrap();
        // 1. Set succeeds and yields an undo token.
        let mut state = State {
            action_in_flight: Some(PendingAction {
                id: 0,
                token: 10,
                op: ActionOp::Set {
                    session_id: "s1".into(),
                    from_modal: true,
                },
            }),
            ..State::default()
        };
        let created = sample_reminder("r1", "s1", ReminderStatus::Pending);
        let outcome = state.apply_response(
            0,
            10,
            Ok(json!({ "action": "set", "ok": true, "reminder": created })),
            false,
            now,
            utc,
        );
        assert!(matches!(
            outcome,
            ApplyOutcome::Updated {
                toast: Some((_, Some(ReminderRevision { ref id, updated_at: 1_800_000_000_000, .. }))),
                close_modal: true,
                conflict: None,
                ..
            } if id == "r1"
        ));

        // 2. Set conflict (`reminder_changed`) returns conflicting remote reminder & updates store.
        let remote = SessionReminder {
            note: Some("Changed on phone".into()),
            updated_at: 1_800_000_050_000,
            ..created.clone()
        };
        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 11,
            op: ActionOp::Set {
                session_id: "s1".into(),
                from_modal: true,
            },
        });
        let conflict_out = state.apply_response(
            0,
            11,
            Ok(json!({
                "action": "set",
                "ok": false,
                "reason": "reminder_changed",
                "reminder": remote
            })),
            false,
            now,
            utc,
        );
        assert!(matches!(
            conflict_out,
            ApplyOutcome::Updated {
                close_modal: false,
                conflict: Some(ref item),
                ..
            } if item.note.as_deref() == Some("Changed on phone")
        ));
        assert_eq!(
            state.reminder("r1").and_then(|r| r.note.as_deref()),
            Some("Changed on phone")
        );

        // 3. Set conflict (`reminder_handled`) flags modal and triggers reload.
        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 12,
            op: ActionOp::Set {
                session_id: "s1".into(),
                from_modal: true,
            },
        });
        let handled_out = state.apply_response(
            0,
            12,
            Ok(json!({ "action": "set", "ok": false, "reason": "reminder_handled" })),
            true,
            now,
            utc,
        );
        assert!(matches!(
            handled_out,
            ApplyOutcome::Updated {
                handled_in_modal: true,
                reload: true,
                ..
            }
        ));

        // 4. Cancel removes reminder and returns undo token; Undo restores it.
        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 13,
            op: ActionOp::Cancel {
                revision: remote.revision(),
            },
        });
        let cancel_out = state.apply_response(
            0,
            13,
            Ok(json!({
                "action": "cancel",
                "ok": true,
                "cancelled": { "id": "r1", "updatedAt": 1_800_000_060_000i64 }
            })),
            false,
            now,
            utc,
        );
        assert!(state.reminder("r1").is_none());
        assert!(matches!(
            cancel_out,
            ApplyOutcome::Updated {
                toast: Some((_, Some(ReminderRevision { ref id, updated_at: 1_800_000_060_000, .. }))),
                ..
            } if id == "r1"
        ));

        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 14,
            op: ActionOp::Undo {
                session_id: "s1".into(),
                id: "r1".into(),
            },
        });
        state.apply_response(
            0,
            14,
            Ok(json!({ "action": "undo", "ok": true, "reminder": created })),
            false,
            now,
            utc,
        );
        assert!(state.reminder("r1").is_some());

        // 5. Undo refusal (`reminder_handled`) notifies and reloads.
        state.action_in_flight = Some(PendingAction {
            id: 0,
            token: 15,
            op: ActionOp::Undo {
                session_id: "s1".into(),
                id: "r1".into(),
            },
        });
        let undo_refused = state.apply_response(
            0,
            15,
            Ok(json!({
                "action": "undo",
                "ok": false,
                "reminder": null,
                "reason": "reminder_handled"
            })),
            false,
            now,
            utc,
        );
        assert!(matches!(
            undo_refused,
            ApplyOutcome::Updated {
                toast: Some((ref msg, None)),
                reload: true,
                ..
            } if msg.contains("already handled")
        ));
    }

    #[test]
    fn last_reply_cache_and_relative_formatting() {
        let utc: OffsetAt = |_| UtcOffset::UTC;
        let now = parse_wall_time("2026-06-15T14:00", utc).unwrap();
        assert_eq!(
            format_reminder_time(now + 60 * 60 * 1_000, now, utc, false),
            "today, 15:00"
        );
        assert_eq!(
            format_reminder_time(now + 60 * 60 * 1_000, now, utc, true),
            "今天 15:00"
        );
        assert_eq!(
            format_reminder_time(now + 24 * 3_600 * 1_000, now, utc, false),
            "tomorrow, 14:00"
        );
        assert_eq!(
            format_relative_ago(now - 5 * 60 * 1_000, now, false),
            "5m ago"
        );
        assert_eq!(
            format_relative_ago(now - 5 * 60 * 1_000, now, true),
            "5 分钟前"
        );

        let mut state = State::default();
        state.last_reply_in_flight.push(PendingLastReply {
            id: 0,
            token: 20,
            session_id: "s1".into(),
        });
        state.apply_response(
            0,
            20,
            Ok(json!({
                "action": "lastReply",
                "sessionId": "s1",
                "supported": true,
                "text": "Finished refactoring tests."
            })),
            false,
            now,
            utc,
        );
        assert_eq!(
            state.last_reply_state("s1"),
            Some(&LastReplyState::Loaded(Some(
                "Finished refactoring tests.".into()
            )))
        );
    }
}
