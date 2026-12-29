//! Live queued-message undo and main-session immediate send/steer state, wire
//! protocol decoding, and composer tray bars for GPUI `--live` mode
//! (`sessions.unqueue(holdForUndo: true)`, `sessions.restoreUnqueued`,
//! `sessions.discardUnqueued`, `sessions.steer`, `sessions.sendNow`).
//!
//! Real host session/item credentials stay inside Node (`preview/live-queueundo.ts`).
//! The desktop UI only holds an opaque, expiring 48-hex handle per row for undo,
//! probes main-session steering capabilities on demand, and re-verifies row binding,
//! session key, agent capability, and request token before updating or sending actions.
use std::collections::BTreeMap;

use gpui::{BoxShadow, Context, Div, FontWeight, Keystroke, Role, Window, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Session, Workbench,
    host::live,
    ui::{Theme, col, icon, row},
};

const NARROW_BAR_WIDTH: f32 = 420.;

fn needs_queue_actions(session: &Session, has_draft: bool) -> bool {
    session.running && !session.waiting && (has_draft || !session.queue.items.is_empty())
}

fn is_valid_hex48(value: &str) -> bool {
    value.len() == 48
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn is_permanent_restore_error(code: &str) -> bool {
    matches!(
        code,
        "not_found"
            | "conflict"
            | "session_closed"
            | "operation_restricted"
            | "invalid_request"
            | "invalid_entry"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImmediateMode {
    Steer,
    SendNow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueueSendAction {
    Hidden,
    Checking,
    Busy {
        mode: ImmediateMode,
        this_entry: bool,
    },
    Ready {
        mode: ImmediateMode,
        shortcut_hint: bool,
    },
}

/// Matches upstream `isQueueSendNowShortcut`:
/// - `Mod+Enter` across all send settings
/// - `Mod+Shift+Enter` additionally when `sendKey === 'mod-enter'` (`!send_with_enter`)
///   and `runningSend === 'queue'` (`queue_while_running`).
///
/// Uses `keys::is_ime_preedit` instead of GPUI's `is_ime_in_progress` directly so
/// Windows Enter without `key_char` is not falsely treated as IME composition.
pub(crate) fn is_queue_send_now_shortcut(
    stroke: &Keystroke,
    is_held: bool,
    send_with_enter: bool,
    queue_while_running: bool,
) -> bool {
    if is_held || crate::keys::is_ime_preedit(stroke) {
        return false;
    }
    if crate::keys::matches_binding(stroke, "Mod+Enter") {
        return true;
    }
    !send_with_enter
        && queue_while_running
        && crate::keys::matches_binding(stroke, "Mod+Shift+Enter")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueueCapabilities {
    agent_id: String,
    steering: bool,
    quick_reply: bool,
    can_interrupt_or_steer: bool,
    held_outside: bool,
    active_running: bool,
    first_sendable_entry: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum CapState {
    #[default]
    Idle,
    Loading {
        token: u32,
        agent_id: String,
    },
    Ready(QueueCapabilities),
    Failed {
        agent_id: String,
        code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingSend {
    token: u32,
    session_key: String,
    entry: String,
    mode: ImmediateMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SendFeedback {
    Failed {
        entry: String,
        mode: ImmediateMode,
        code: String,
    },
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeldUndo {
    session_key: String,
    handle: String,
    window_seconds: u32,
    attachment_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingOp {
    Remove { entry: String },
    Restore { handle: String },
    Discard { handle: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingRequest {
    token: u32,
    session_key: String,
    op: PendingOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Feedback {
    RemoveFailed { entry: String, code: String },
    RestoreFailed { code: String, retryable: bool },
    RestoreExpired,
    DiscardFailed { code: String },
    CleanupFailed,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RowState {
    session_key: String,
    held: Option<HeldUndo>,
    pending: Option<PendingRequest>,
    feedback: Option<Feedback>,
    caps: CapState,
    caps_dirty: bool,
    send_pending: Option<PendingSend>,
    send_feedback: Option<SendFeedback>,
}

impl RowState {
    fn is_empty(&self) -> bool {
        self.held.is_none()
            && self.pending.is_none()
            && self.feedback.is_none()
            && self.send_pending.is_none()
            && self.send_feedback.is_none()
            && matches!(self.caps, CapState::Idle)
            && !self.caps_dirty
    }

    fn has_undo_bar(&self) -> bool {
        self.held.is_some() || self.pending.is_some() || self.feedback.is_some()
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
enum WireResponse {
    #[serde(rename = "removed", rename_all = "camelCase")]
    Removed {
        handle: String,
        window_ms: u64,
        #[serde(default)]
        attachment_count: usize,
    },
    #[serde(rename = "restored")]
    Restored {
        handle: String,
        #[serde(default)]
        restored: bool,
    },
    #[serde(rename = "discarded")]
    Discarded {
        #[serde(default)]
        handle: Option<String>,
    },
    #[serde(rename = "capabilities", rename_all = "camelCase")]
    Capabilities {
        agent_id: String,
        #[serde(default)]
        steering: bool,
        #[serde(default)]
        quick_reply: bool,
        #[serde(default)]
        can_interrupt_or_steer: bool,
        #[serde(default)]
        held_outside: bool,
        #[serde(default)]
        active_running: bool,
        #[serde(default)]
        first_sendable_entry: Option<String>,
    },
    #[serde(rename = "steered")]
    Steered { entry: String },
    #[serde(rename = "sentNow")]
    SentNow { entry: String },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum WirePushEvent {
    #[serde(rename = "expired")]
    Expired { handle: String },
    #[serde(rename = "capabilitiesChanged")]
    CapabilitiesChanged,
    #[serde(rename = "cleanupFailed")]
    CleanupFailed { error: String },
}

#[derive(Default)]
pub(crate) struct State {
    rows: BTreeMap<usize, RowState>,
    recent_release: BTreeMap<usize, String>,
}

impl State {
    fn row_for(&self, id: usize, session_key: &str) -> Option<&RowState> {
        self.rows
            .get(&id)
            .filter(|row| row.session_key == session_key)
    }

    fn ensure_row(&mut self, id: usize, session_key: &str) -> &mut RowState {
        let stale = self
            .rows
            .get(&id)
            .is_some_and(|row| row.session_key != session_key);
        if stale {
            self.rows.remove(&id);
            self.recent_release.remove(&id);
        } else if self
            .recent_release
            .get(&id)
            .is_some_and(|key| key != session_key)
        {
            self.recent_release.remove(&id);
        }
        self.rows.entry(id).or_insert_with(|| RowState {
            session_key: session_key.to_owned(),
            held: None,
            pending: None,
            feedback: None,
            caps: CapState::Idle,
            caps_dirty: false,
            send_pending: None,
            send_feedback: None,
        })
    }

    fn prune_if_empty(&mut self, id: usize) {
        if self.rows.get(&id).is_some_and(RowState::is_empty) {
            self.rows.remove(&id);
        }
    }

    fn is_undo_busy(&self, id: usize, session_key: &str) -> bool {
        self.row_for(id, session_key)
            .is_some_and(|row| row.pending.is_some())
    }

    fn is_send_busy(&self, id: usize, session_key: &str) -> bool {
        self.row_for(id, session_key)
            .is_some_and(|row| row.send_pending.is_some())
    }

    fn is_entry_busy(&self, id: usize, session_key: &str, entry: &str) -> bool {
        self.row_for(id, session_key).is_some_and(|row| {
            matches!(
                row.pending.as_ref().map(|pending| &pending.op),
                Some(PendingOp::Remove { entry: active }) if active == entry
            ) || row
                .send_pending
                .as_ref()
                .is_some_and(|pending| pending.entry == entry)
        })
    }

    fn active_handle(&self, id: usize, session_key: &str) -> Option<&str> {
        self.row_for(id, session_key)
            .and_then(|row| row.held.as_ref())
            .filter(|held| held.session_key == session_key)
            .map(|held| held.handle.as_str())
    }

    fn needs_capabilities(&self, id: usize, session_key: &str, agent_id: &str) -> bool {
        if agent_id.is_empty() {
            return false;
        }
        let Some(row) = self.row_for(id, session_key) else {
            return true;
        };
        if matches!(row.caps, CapState::Loading { .. }) {
            return false;
        }
        if row.caps_dirty {
            return true;
        }
        match &row.caps {
            CapState::Idle => true,
            CapState::Ready(caps) => caps.agent_id != agent_id,
            CapState::Failed {
                agent_id: failed_agent,
                ..
            } => failed_agent != agent_id,
            CapState::Loading { .. } => false,
        }
    }

    fn allows_immediate_send(
        &self,
        id: usize,
        session_key: &str,
        agent_id: &str,
        mode: ImmediateMode,
    ) -> bool {
        let Some(CapState::Ready(caps)) = self.row_for(id, session_key).map(|row| &row.caps) else {
            return false;
        };
        caps.agent_id == agent_id
            && !caps.held_outside
            && caps.can_interrupt_or_steer
            && caps.active_running
            && (mode == ImmediateMode::SendNow || caps.steering)
    }

    fn first_sendable_target(
        &self,
        id: usize,
        session_key: &str,
        agent_id: &str,
    ) -> Option<(String, ImmediateMode)> {
        let row = self.row_for(id, session_key)?;
        if row.caps_dirty || row.send_pending.is_some() || row.pending.is_some() {
            return None;
        }
        let CapState::Ready(caps) = &row.caps else {
            return None;
        };
        if caps.agent_id != agent_id
            || caps.held_outside
            || !caps.can_interrupt_or_steer
            || !caps.active_running
        {
            return None;
        }
        let entry = caps.first_sendable_entry.as_deref()?;
        if entry.trim().is_empty() {
            return None;
        }
        let mode = if caps.steering {
            ImmediateMode::Steer
        } else {
            ImmediateMode::SendNow
        };
        Some((entry.to_owned(), mode))
    }

    fn begin_capabilities(
        &mut self,
        id: usize,
        session_key: &str,
        agent_id: String,
        token: u32,
    ) -> bool {
        if token == 0 || agent_id.is_empty() {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        if matches!(row.caps, CapState::Loading { .. }) {
            return false;
        }
        row.caps = CapState::Loading { token, agent_id };
        row.caps_dirty = false;
        true
    }

    fn record_capabilities_failed(
        &mut self,
        id: usize,
        session_key: &str,
        agent_id: String,
        code: &str,
    ) {
        let row = self.ensure_row(id, session_key);
        row.caps = CapState::Failed {
            agent_id,
            code: code.to_owned(),
        };
        row.caps_dirty = false;
    }

    fn begin_send(
        &mut self,
        id: usize,
        session_key: &str,
        entry: String,
        mode: ImmediateMode,
        token: u32,
    ) -> bool {
        if token == 0 || self.is_send_busy(id, session_key) || self.is_undo_busy(id, session_key) {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        row.send_pending = Some(PendingSend {
            token,
            session_key: session_key.to_owned(),
            entry,
            mode,
        });
        row.send_feedback = None;
        true
    }

    fn record_send_disconnected(&mut self, id: usize, session_key: &str) {
        let row = self.ensure_row(id, session_key);
        row.send_pending = None;
        row.send_feedback = Some(SendFeedback::Disconnected);
    }

    fn clear_send_feedback(&mut self, id: usize, session_key: &str) -> bool {
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|row| row.session_key == session_key)
        else {
            return false;
        };
        if row.send_feedback.take().is_none() {
            return false;
        }
        self.prune_if_empty(id);
        true
    }

    fn begin_remove(&mut self, id: usize, session_key: &str, entry: String, token: u32) -> bool {
        if token == 0 || self.is_undo_busy(id, session_key) || self.is_send_busy(id, session_key) {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        row.pending = Some(PendingRequest {
            token,
            session_key: session_key.to_owned(),
            op: PendingOp::Remove { entry },
        });
        row.feedback = None;
        true
    }

    fn begin_restore(&mut self, id: usize, session_key: &str, handle: String, token: u32) -> bool {
        if token == 0 || self.is_undo_busy(id, session_key) {
            return false;
        }
        if self.active_handle(id, session_key) != Some(handle.as_str()) {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        row.pending = Some(PendingRequest {
            token,
            session_key: session_key.to_owned(),
            op: PendingOp::Restore { handle },
        });
        row.feedback = None;
        true
    }

    fn begin_discard(&mut self, id: usize, session_key: &str, handle: String, token: u32) -> bool {
        if token == 0 || self.is_undo_busy(id, session_key) {
            return false;
        }
        if self.active_handle(id, session_key) != Some(handle.as_str()) {
            return false;
        }
        let row = self.ensure_row(id, session_key);
        row.pending = Some(PendingRequest {
            token,
            session_key: session_key.to_owned(),
            op: PendingOp::Discard { handle },
        });
        row.feedback = None;
        true
    }

    fn record_disconnected(&mut self, id: usize, session_key: &str) {
        let row = self.ensure_row(id, session_key);
        row.pending = None;
        row.held = None;
        row.feedback = Some(Feedback::Disconnected);
    }

    fn clear_feedback(&mut self, id: usize, session_key: &str) -> bool {
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|row| row.session_key == session_key)
        else {
            return false;
        };
        if row.feedback.take().is_none() {
            return false;
        }
        self.prune_if_empty(id);
        true
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        bound_session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            return self.apply_push_event(id, bound_session_key, result);
        }
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if bound_session_key != Some(row.session_key.as_str()) {
            self.rows.remove(&id);
            self.recent_release.remove(&id);
            return true;
        }

        if let CapState::Loading {
            token: cap_token,
            agent_id: expected_agent,
        } = &row.caps
            && *cap_token == token
        {
            let expected_agent = expected_agent.clone();
            match result {
                Ok(value) => match serde_json::from_value::<WireResponse>(value) {
                    Ok(WireResponse::Capabilities {
                        agent_id,
                        steering,
                        quick_reply,
                        can_interrupt_or_steer,
                        held_outside,
                        active_running,
                        first_sendable_entry,
                    }) if !agent_id.is_empty() && agent_id == expected_agent => {
                        row.caps = CapState::Ready(QueueCapabilities {
                            agent_id,
                            steering,
                            quick_reply,
                            can_interrupt_or_steer,
                            held_outside,
                            active_running,
                            first_sendable_entry: first_sendable_entry
                                .filter(|value| !value.trim().is_empty()),
                        });
                    }
                    _ => {
                        row.caps = CapState::Failed {
                            agent_id: expected_agent,
                            code: "request_failed".into(),
                        };
                    }
                },
                Err(code) => {
                    row.caps = CapState::Failed {
                        agent_id: expected_agent,
                        code: normalize_code(code),
                    };
                }
            }
            self.prune_if_empty(id);
            return true;
        }

        if let Some(pending_send) = row.send_pending.take_if(|pending| pending.token == token) {
            if bound_session_key != Some(pending_send.session_key.as_str()) {
                self.rows.remove(&id);
                return true;
            }
            match result {
                Ok(value) => match (
                    pending_send.mode,
                    serde_json::from_value::<WireResponse>(value),
                ) {
                    (ImmediateMode::Steer, Ok(WireResponse::Steered { entry }))
                    | (ImmediateMode::SendNow, Ok(WireResponse::SentNow { entry }))
                        if entry == pending_send.entry =>
                    {
                        row.send_feedback = None;
                    }
                    _ => {
                        row.send_feedback = Some(SendFeedback::Failed {
                            entry: pending_send.entry,
                            mode: pending_send.mode,
                            code: "request_failed".into(),
                        });
                    }
                },
                Err(code) => {
                    let code = normalize_code(code);
                    if matches!(code.as_str(), "conflict" | "operation_restricted") {
                        row.caps_dirty = true;
                    }
                    row.send_feedback = Some(SendFeedback::Failed {
                        entry: pending_send.entry,
                        mode: pending_send.mode,
                        code,
                    });
                }
            }
            self.prune_if_empty(id);
            return true;
        }

        let Some(pending) = row.pending.take_if(|pending| pending.token == token) else {
            return false;
        };
        if bound_session_key != Some(pending.session_key.as_str()) {
            self.rows.remove(&id);
            return true;
        }

        match pending.op {
            PendingOp::Remove { entry } => match result {
                Ok(value) => match serde_json::from_value::<WireResponse>(value) {
                    Ok(WireResponse::Removed {
                        handle,
                        window_ms,
                        attachment_count,
                    }) if is_valid_hex48(&handle) && window_ms > 0 => {
                        let window_seconds = window_ms.div_ceil(1000).clamp(1, 60) as u32;
                        row.held = Some(HeldUndo {
                            session_key: pending.session_key,
                            handle,
                            window_seconds,
                            attachment_count,
                        });
                        row.feedback = None;
                    }
                    _ => {
                        row.feedback = Some(Feedback::RemoveFailed {
                            entry,
                            code: "request_failed".into(),
                        });
                    }
                },
                Err(code) => {
                    row.feedback = Some(Feedback::RemoveFailed {
                        entry,
                        code: normalize_code(code),
                    });
                }
            },
            PendingOp::Restore { handle } => match result {
                Ok(value) => match serde_json::from_value::<WireResponse>(value) {
                    Ok(WireResponse::Restored {
                        handle: resp_handle,
                        restored,
                    }) if resp_handle == handle => {
                        if row.held.as_ref().is_some_and(|held| held.handle == handle) {
                            row.held = None;
                        }
                        row.feedback = if restored {
                            None
                        } else {
                            Some(Feedback::RestoreExpired)
                        };
                    }
                    _ => {
                        row.feedback = Some(Feedback::RestoreFailed {
                            code: "request_failed".into(),
                            retryable: row.held.as_ref().is_some_and(|held| held.handle == handle),
                        });
                    }
                },
                Err(code) => {
                    let code = normalize_code(code);
                    if is_permanent_restore_error(&code) {
                        if row.held.as_ref().is_some_and(|held| held.handle == handle) {
                            row.held = None;
                        }
                        row.feedback = Some(if code == "not_found" {
                            Feedback::RestoreExpired
                        } else {
                            Feedback::RestoreFailed {
                                code,
                                retryable: false,
                            }
                        });
                    } else {
                        let retryable = row.held.as_ref().is_some_and(|held| held.handle == handle);
                        row.feedback = Some(Feedback::RestoreFailed { code, retryable });
                    }
                }
            },
            PendingOp::Discard { handle } => match result {
                Ok(value) => match serde_json::from_value::<WireResponse>(value) {
                    Ok(WireResponse::Discarded {
                        handle: resp_handle,
                    }) if resp_handle.as_deref().is_none_or(|value| value == handle) => {
                        if row.held.as_ref().is_some_and(|held| held.handle == handle) {
                            row.held = None;
                        }
                        row.feedback = None;
                    }
                    _ => {
                        row.feedback = Some(Feedback::DiscardFailed {
                            code: "request_failed".into(),
                        });
                    }
                },
                Err(code) => {
                    let code = normalize_code(code);
                    if matches!(code.as_str(), "not_found" | "conflict" | "session_closed") {
                        if row.held.as_ref().is_some_and(|held| held.handle == handle) {
                            row.held = None;
                        }
                        row.feedback = None;
                    } else {
                        row.feedback = Some(Feedback::DiscardFailed { code });
                    }
                }
            },
        }

        self.prune_if_empty(id);
        true
    }

    fn apply_push_event(
        &mut self,
        id: usize,
        bound_session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        let Ok(value) = result else {
            return false;
        };
        let Ok(event) = serde_json::from_value::<WirePushEvent>(value) else {
            return false;
        };
        match event {
            WirePushEvent::CleanupFailed { error } => {
                if error != "cleanup_failed" {
                    return false;
                }
                if let Some(row) = self.rows.get_mut(&id) {
                    if bound_session_key != Some(row.session_key.as_str()) {
                        self.rows.remove(&id);
                        self.recent_release.remove(&id);
                        return true;
                    }
                    self.recent_release.remove(&id);
                    row.feedback = Some(Feedback::CleanupFailed);
                    return true;
                }
                if let Some(released_key) = self.recent_release.remove(&id)
                    && bound_session_key == Some(released_key.as_str())
                {
                    let row = self.ensure_row(id, &released_key);
                    row.feedback = Some(Feedback::CleanupFailed);
                    return true;
                }
                false
            }
            WirePushEvent::CapabilitiesChanged => {
                let Some(row) = self.rows.get_mut(&id) else {
                    return false;
                };
                if bound_session_key != Some(row.session_key.as_str()) {
                    self.rows.remove(&id);
                    self.recent_release.remove(&id);
                    return true;
                }
                row.caps_dirty = true;
                true
            }
            WirePushEvent::Expired { handle } => {
                if !is_valid_hex48(&handle) {
                    return false;
                }
                let Some(row) = self.rows.get_mut(&id) else {
                    return false;
                };
                if bound_session_key != Some(row.session_key.as_str()) {
                    self.rows.remove(&id);
                    self.recent_release.remove(&id);
                    return true;
                }
                if matches!(
                    row.pending.as_ref().map(|pending| &pending.op),
                    Some(PendingOp::Restore { handle: active }) if *active == handle
                ) {
                    return false;
                }
                if !row.held.as_ref().is_some_and(|held| held.handle == handle) {
                    return false;
                }
                row.held = None;
                let released_key = row.session_key.clone();
                if matches!(
                    row.feedback,
                    Some(Feedback::RestoreFailed {
                        retryable: true,
                        ..
                    })
                ) {
                    row.feedback = Some(Feedback::RestoreExpired);
                }
                self.recent_release.insert(id, released_key);
                self.prune_if_empty(id);
                true
            }
        }
    }
}

fn normalize_code(code: String) -> String {
    if code.trim().is_empty() {
        "request_failed".to_owned()
    } else {
        code
    }
}

fn live_session_key(session: &Session) -> Option<&str> {
    if session.archived || !session.session_available() || !session.live.current() {
        return None;
    }
    session.live.session_key()
}

fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "not_found" => t.tr(
            "That queued message is no longer available.",
            "该排队消息已不可用。",
        ),
        "conflict" => t.tr(
            "Session state changed. Check the queue before retrying.",
            "会话状态已变化，请先核对队列再重试。",
        ),
        "session_busy" => t.tr(
            "Another queue operation or turn state blocks this action right now.",
            "当前有队列操作或回合状态冲突，请稍候重试。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "Session is not active. Reopen it before updating the queue.",
            "会话未处于活动状态，请重新打开后再操作队列。",
        ),
        "operation_restricted" => t.tr(
            "This session or agent does not allow this queue action right now.",
            "当前会话或智能体暂不支持此队列操作。",
        ),
        "unqueue_failed" => t.tr(
            "Could not update the queued message. Try again.",
            "未能更新该排队消息，请重试。",
        ),
        "sendnow_failed" => t.tr(
            "Could not send the queued message now. It remains in the queue.",
            "未能立即发送该排队消息，消息仍保留在队列中。",
        ),
        other => live::label(other, t),
    }
}

fn held_sub_note(held: &HeldUndo, t: Theme) -> String {
    let seconds = held.window_seconds;
    if held.attachment_count > 0 {
        let count = held.attachment_count;
        if t.zh {
            format!("含 {count} 个附件 · {seconds} 秒内撤销可原位恢复")
        } else if count == 1 {
            format!("1 attachment · Undo within {seconds}s to restore in place")
        } else {
            format!("{count} attachments · Undo within {seconds}s to restore in place")
        }
    } else if t.zh {
        format!("{seconds} 秒内撤销可原位恢复")
    } else {
        format!("Undo within {seconds}s to restore in place")
    }
}

fn bar_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), t.c("composer-line-strong")).spread_radius(px(0.5)),
        BoxShadow::new(
            px(0.),
            px(1.),
            t.c("canvas-ink").opacity(if t.dark { 0.4 } else { 0.05 }),
        )
        .blur_radius(px(1.)),
    ]
}

struct StatusCard {
    glyph: &'static str,
    glyph_color: gpui::Hsla,
    title: String,
    detail: Option<String>,
    detail_color: gpui::Hsla,
    actions: Div,
}

fn render_status_card(t: Theme, narrow: bool, spec: StatusCard) -> Div {
    let StatusCard {
        glyph,
        glyph_color,
        title,
        detail,
        detail_color,
        actions,
    } = spec;
    let card = div()
        .min_w_0()
        .rounded(px(10.))
        .bg(t.c("composer-bg"))
        .shadow(bar_shadow(t))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(t.c("composer-ink"));

    if narrow {
        card.px(px(9.)).py(px(6.)).child(
            col()
                .min_w_0()
                .gap(px(4.))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(icon(glyph, 14., glyph_color))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(actions),
                )
                .when_some(detail, |d, note| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(detail_color)
                            .child(note),
                    )
                }),
        )
    } else {
        card.h(px(34.)).pl(px(9.)).pr(px(5.)).child(
            row()
                .h_full()
                .min_w_0()
                .gap(px(7.))
                .child(icon(glyph, 14., glyph_color))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .when_some(detail, |d, note| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_color(detail_color)
                                    .child(format!("· {note}")),
                            )
                        }),
                )
                .child(actions),
        )
    }
}

impl Workbench {
    pub(crate) fn is_queue_entry_busy_live(&self, session_ix: usize, entry: &str) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(session_key) = self.sessions.get(session_ix).and_then(live_session_key) else {
            return false;
        };
        self.live_queueundo
            .is_entry_busy(session_ix, session_key, entry)
    }

    pub(crate) fn live_queue_quick_reply(&self, session_ix: usize) -> bool {
        let Some(session) = self.sessions.get(session_ix) else {
            return false;
        };
        let Some(key) = live_session_key(session) else {
            return false;
        };
        self.live_queue_steering(session_ix)
            && self
                .live_queueundo
                .row_for(session_ix, key)
                .is_some_and(|row| matches!(&row.caps, CapState::Ready(caps) if caps.quick_reply))
    }

    pub(crate) fn live_queue_steering(&self, session_ix: usize) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return false;
        };
        let Some(session_key) = live_session_key(session) else {
            return false;
        };
        self.live_queueundo.allows_immediate_send(
            session_ix,
            session_key,
            &session.live.agent_id,
            ImmediateMode::Steer,
        )
    }

    pub(crate) fn live_queue_send_action(&self, session_ix: usize, entry: &str) -> QueueSendAction {
        if self.live.is_none() {
            return QueueSendAction::Hidden;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return QueueSendAction::Hidden;
        };
        if !session.running || session.waiting {
            return QueueSendAction::Hidden;
        }
        let Some(session_key) = live_session_key(session) else {
            return QueueSendAction::Hidden;
        };
        let row = self.live_queueundo.row_for(session_ix, session_key);
        if let Some(pending) = row.and_then(|r| r.send_pending.as_ref()) {
            return QueueSendAction::Busy {
                mode: pending.mode,
                this_entry: pending.entry == entry,
            };
        }
        match row.map(|r| &r.caps) {
            Some(CapState::Ready(caps)) if caps.agent_id == session.live.agent_id => {
                if caps.held_outside || !caps.can_interrupt_or_steer || !caps.active_running {
                    QueueSendAction::Hidden
                } else {
                    let shortcut_hint = row.is_some_and(|r| !r.caps_dirty)
                        && caps.first_sendable_entry.as_deref() == Some(entry);
                    let mode = if caps.steering {
                        ImmediateMode::Steer
                    } else {
                        ImmediateMode::SendNow
                    };
                    QueueSendAction::Ready {
                        mode,
                        shortcut_hint,
                    }
                }
            }
            Some(CapState::Failed { agent_id, .. }) if *agent_id == session.live.agent_id => {
                QueueSendAction::Hidden
            }
            _ if self.services_ready() && !session.live.agent_id.is_empty() => {
                QueueSendAction::Checking
            }
            _ => QueueSendAction::Hidden,
        }
    }

    pub(crate) fn schedule_queue_capabilities(&self, session_ix: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || session_ix != self.active || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        if !needs_queue_actions(session, self.composer.has_draft_content(cx)) {
            return;
        }
        let Some(session_key) = live_session_key(session) else {
            return;
        };
        if !self
            .live_queueundo
            .needs_capabilities(session_ix, session_key, &session.live.agent_id)
        {
            return;
        }
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                if this.active == session_ix {
                    this.ensure_queue_capabilities(session_ix, false, cx);
                }
            });
        });
    }

    fn ensure_queue_capabilities(
        &mut self,
        session_ix: usize,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        let Some(session_key) = live_session_key(session).map(str::to_owned) else {
            return;
        };
        let agent_id = session.live.agent_id.clone();
        if agent_id.is_empty() {
            return;
        }
        if !force
            && !self
                .live_queueundo
                .needs_capabilities(session_ix, &session_key, &agent_id)
        {
            return;
        }
        if !self.services_ready() {
            self.live_queueundo.record_capabilities_failed(
                session_ix,
                &session_key,
                agent_id,
                "disconnected",
            );
            cx.notify();
            return;
        }
        let Some(token) = self.send_service(
            "queueundo",
            session_ix,
            json!({ "action": "capabilities" }),
            cx,
        ) else {
            self.live_queueundo.record_capabilities_failed(
                session_ix,
                &session_key,
                agent_id,
                "disconnected",
            );
            cx.notify();
            return;
        };
        if self
            .live_queueundo
            .begin_capabilities(session_ix, &session_key, agent_id, token)
        {
            cx.notify();
        }
    }

    pub(crate) fn trigger_live_queue_send_first(
        &mut self,
        session_ix: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || session_ix != self.active || !self.services_ready() {
            return false;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return false;
        };
        if session.is_draft()
            || !session.running
            || session.waiting
            || session.live.changing()
            || session.live.permissions > 0
            || session.messages.iter().any(crate::Message::pending)
            || !session.queue.pending.is_empty()
            || !session.queue.editing.is_empty()
            // The active editor was checked by the caller. Its saved copy
            // can be stale, and stashed prompts are separate from the editor.
            || session.stash.has_pending_restore()
        {
            return false;
        }
        let Some(session_key) = live_session_key(session).map(str::to_owned) else {
            return false;
        };
        let agent_id = session.live.agent_id.clone();
        let Some((expected_entry, mode)) =
            self.live_queueundo
                .first_sendable_target(session_ix, &session_key, &agent_id)
        else {
            return false;
        };
        if !session
            .queue
            .items
            .iter()
            .any(|item| item.entry == expected_entry)
        {
            return false;
        }
        let mode_wire = match mode {
            ImmediateMode::Steer => "steer",
            ImmediateMode::SendNow => "sendNow",
        };
        let Some(token) = self.send_service(
            "queueundo",
            session_ix,
            json!({
                "action": "sendFirst",
                "expectedEntry": expected_entry,
                "mode": mode_wire,
            }),
            cx,
        ) else {
            self.live_queueundo
                .record_send_disconnected(session_ix, &session_key);
            cx.notify();
            return true;
        };
        if self
            .live_queueundo
            .begin_send(session_ix, &session_key, expected_entry, mode, token)
        {
            cx.notify();
        }
        true
    }

    pub(crate) fn trigger_live_queue_send(
        &mut self,
        session_ix: usize,
        entry: &str,
        mode: ImmediateMode,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        if !session.running || session.waiting {
            return;
        }
        let Some(session_key) = live_session_key(session).map(str::to_owned) else {
            return;
        };
        let agent_id = session.live.agent_id.clone();
        if session.queue.editing.contains_key(entry)
            || !session.queue.items.iter().any(|item| item.entry == entry)
        {
            return;
        }
        if self.live_queueundo.is_send_busy(session_ix, &session_key)
            || self.live_queueundo.is_undo_busy(session_ix, &session_key)
        {
            return;
        }
        if !self
            .live_queueundo
            .allows_immediate_send(session_ix, &session_key, &agent_id, mode)
        {
            return;
        }
        if !self.services_ready() {
            self.live_queueundo
                .record_send_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        }
        let action = match mode {
            ImmediateMode::Steer => "steer",
            ImmediateMode::SendNow => "sendNow",
        };
        let Some(token) = self.send_service(
            "queueundo",
            session_ix,
            json!({
                "action": action,
                "entry": entry,
            }),
            cx,
        ) else {
            self.live_queueundo
                .record_send_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        };
        if self
            .live_queueundo
            .begin_send(session_ix, &session_key, entry.to_owned(), mode, token)
        {
            cx.notify();
        }
    }

    pub(crate) fn remove_queued_with_undo(
        &mut self,
        session_ix: usize,
        entry: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        let Some(session_key) = live_session_key(session).map(str::to_owned) else {
            return;
        };
        if session.queue.editing.contains_key(entry)
            || !session.queue.items.iter().any(|item| item.entry == entry)
        {
            return;
        }
        if self.live_queueundo.is_undo_busy(session_ix, &session_key)
            || self.live_queueundo.is_send_busy(session_ix, &session_key)
        {
            return;
        }
        if !self.services_ready() {
            self.live_queueundo
                .record_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        }
        let Some(token) = self.send_service(
            "queueundo",
            session_ix,
            json!({
                "action": "remove",
                "entry": entry,
            }),
            cx,
        ) else {
            self.live_queueundo
                .record_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        };
        if self
            .live_queueundo
            .begin_remove(session_ix, &session_key, entry.to_owned(), token)
        {
            cx.notify();
        }
    }

    fn restore_queued_undo(&mut self, session_ix: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        let Some(session_key) = self
            .sessions
            .get(session_ix)
            .and_then(live_session_key)
            .map(str::to_owned)
        else {
            return;
        };
        if self.live_queueundo.is_undo_busy(session_ix, &session_key) {
            return;
        }
        let Some(handle) = self
            .live_queueundo
            .active_handle(session_ix, &session_key)
            .map(str::to_owned)
        else {
            return;
        };
        if !self.services_ready() {
            self.live_queueundo
                .record_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        }
        let Some(token) = self.send_service(
            "queueundo",
            session_ix,
            json!({
                "action": "restore",
                "handle": handle,
            }),
            cx,
        ) else {
            self.live_queueundo
                .record_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        };
        if self
            .live_queueundo
            .begin_restore(session_ix, &session_key, handle, token)
        {
            cx.notify();
        }
    }

    pub(crate) fn discard_queued_undo(&mut self, session_ix: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        let Some(session_key) = self
            .sessions
            .get(session_ix)
            .and_then(live_session_key)
            .map(str::to_owned)
        else {
            return;
        };
        if self.live_queueundo.is_undo_busy(session_ix, &session_key) {
            return;
        }
        let Some(handle) = self
            .live_queueundo
            .active_handle(session_ix, &session_key)
            .map(str::to_owned)
        else {
            if self.live_queueundo.clear_feedback(session_ix, &session_key) {
                cx.notify();
            }
            return;
        };
        if !self.services_ready() {
            self.live_queueundo
                .record_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        }
        let Some(token) = self.send_service(
            "queueundo",
            session_ix,
            json!({
                "action": "discard",
                "handle": handle,
            }),
            cx,
        ) else {
            self.live_queueundo
                .record_disconnected(session_ix, &session_key);
            cx.notify();
            return;
        };
        if self
            .live_queueundo
            .begin_discard(session_ix, &session_key, handle, token)
        {
            cx.notify();
        }
    }

    fn dismiss_queue_undo_feedback(&mut self, session_ix: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        if let Some(session_key) = self
            .sessions
            .get(session_ix)
            .and_then(live_session_key)
            .map(str::to_owned)
            && self.live_queueundo.clear_feedback(session_ix, &session_key)
        {
            cx.notify();
        }
    }

    fn dismiss_queue_send_feedback(&mut self, session_ix: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || session_ix != self.active {
            return;
        }
        if let Some(session_key) = self
            .sessions
            .get(session_ix)
            .and_then(live_session_key)
            .map(str::to_owned)
            && self
                .live_queueundo
                .clear_send_feedback(session_ix, &session_key)
        {
            cx.notify();
        }
    }

    pub(crate) fn receive_queueundo(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bound_key = self
            .sessions
            .get(id)
            .and_then(|session| session.live.session_key())
            .map(str::to_owned);
        if self
            .live_queueundo
            .apply_response(id, token, bound_key.as_deref(), result)
        {
            cx.notify();
        }
    }

    pub(crate) fn queue_status_bars(
        &self,
        session_ix: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let mut bars = Vec::new();
        if let Some(send_bar) = self.queue_send_bar(session_ix, width, cx) {
            bars.push(send_bar);
        }
        if let Some(undo_bar) = self.queue_undo_bar(session_ix, width, cx) {
            bars.push(undo_bar);
        }
        bars
    }

    fn queue_send_bar(&self, session_ix: usize, width: f32, cx: &mut Context<Self>) -> Option<Div> {
        self.live.as_ref()?;
        let session = self.sessions.get(session_ix)?;
        let session_key = live_session_key(session)?;
        let row_state = self.live_queueundo.row_for(session_ix, session_key)?;
        let t = self.theme;
        let focused = self.active == session_ix;
        let ready = self.services_ready();
        let narrow = width < NARROW_BAR_WIDTH;

        let make_ghost_button = |id: (&'static str, usize), label: &'static str, enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(7.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    t.c("composer-muted")
                } else {
                    t.c("composer-muted").opacity(0.55)
                })
                .when(enabled, |d| {
                    d.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(t.c("composer-chip-hover"))
                                .text_color(t.c("composer-ink"))
                        })
                        .focus_visible(|s| {
                            s.bg(t.c("control-on-tint"))
                                .border_1()
                                .border_color(t.c("focus-ring-color"))
                        })
                })
                .child(label)
        };

        let make_dismiss_icon = |id: (&'static str, usize), enabled: bool| {
            let label = t.tr("Dismiss", "关闭");
            row()
                .id(id)
                .size(px(24.))
                .rounded(px(6.))
                .justify_center()
                .flex_shrink_0()
                .when(enabled, |d| {
                    d.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .focus_visible(|s| {
                            s.bg(t.c("control-on-tint"))
                                .border_1()
                                .border_color(t.c("focus-ring-color"))
                        })
                })
                .child(icon(
                    "Cancel01Icon",
                    13.,
                    if enabled {
                        t.c("composer-muted")
                    } else {
                        t.c("composer-muted").opacity(0.5)
                    },
                ))
        };

        if let Some(pending) = &row_state.send_pending {
            let title = match pending.mode {
                ImmediateMode::Steer => t.tr("Steering queued message…", "正在引导插队发送…"),
                ImmediateMode::SendNow => {
                    t.tr("Sending queued message now…", "正在立即发送排队消息…")
                }
            };
            return Some(render_status_card(
                t,
                narrow,
                StatusCard {
                    glyph: "RefreshIcon",
                    glyph_color: t.c("composer-muted"),
                    title: title.to_owned(),
                    detail: None,
                    detail_color: t.c("composer-muted"),
                    actions: row().flex_shrink_0(),
                },
            ));
        }

        if let Some(feedback) = &row_state.send_feedback {
            return match feedback {
                SendFeedback::Failed { entry, mode, code } => {
                    let can_retry = focused
                        && ready
                        && row_state.pending.is_none()
                        && session.running
                        && !session.waiting
                        && session.queue.items.iter().any(|item| item.entry == *entry)
                        && !session.queue.editing.contains_key(entry)
                        && self.live_queueundo.allows_immediate_send(
                            session_ix,
                            session_key,
                            &session.live.agent_id,
                            *mode,
                        );
                    let retry_entry = entry.clone();
                    let retry_mode = *mode;
                    let mut btns = row().gap(px(4.)).flex_shrink_0();
                    if can_retry {
                        btns = btns.child(
                            make_ghost_button(
                                ("queueundo-retry-send", session_ix),
                                t.tr("Retry", "重试"),
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.trigger_live_queue_send(
                                        session_ix,
                                        &retry_entry,
                                        retry_mode,
                                        cx,
                                    );
                                },
                            )),
                        );
                    }
                    btns =
                        btns.child(
                            make_dismiss_icon(("queueundo-dismiss-send", session_ix), focused)
                                .when(focused, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_queue_send_feedback(session_ix, cx);
                                    }))
                                }),
                        );
                    let title = match mode {
                        ImmediateMode::Steer => t.tr("Steer failed", "引导插队失败"),
                        ImmediateMode::SendNow => t.tr("Send now failed", "立即发送失败"),
                    };
                    Some(render_status_card(
                        t,
                        narrow,
                        StatusCard {
                            glyph: "AlertCircleIcon",
                            glyph_color: t.c("danger"),
                            title: title.to_owned(),
                            detail: Some(error_label(code, t).to_owned()),
                            detail_color: t.c("danger"),
                            actions: btns,
                        },
                    ))
                }
                SendFeedback::Disconnected => {
                    let btns = row().gap(px(4.)).flex_shrink_0().child(
                        make_dismiss_icon(("queueundo-dismiss-send-disc", session_ix), focused)
                            .when(focused, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.dismiss_queue_send_feedback(session_ix, cx);
                                }))
                            }),
                    );
                    Some(render_status_card(
                        t,
                        narrow,
                        StatusCard {
                            glyph: "AlertCircleIcon",
                            glyph_color: t.c("danger"),
                            title: t
                                .tr("Local services disconnected", "本机服务已断开")
                                .to_owned(),
                            detail: Some(
                                t.tr(
                                    "Reconnect before sending queued messages now.",
                                    "请先重新连接本机服务，再立即发送或插队。",
                                )
                                .to_owned(),
                            ),
                            detail_color: t.c("danger"),
                            actions: btns,
                        },
                    ))
                }
            };
        }

        if let CapState::Failed { agent_id, code } = &row_state.caps
            && needs_queue_actions(session, focused && self.composer.has_draft_content(cx))
            && *agent_id == session.live.agent_id
        {
            let can_retry = focused && ready;
            let btns = row().gap(px(4.)).flex_shrink_0().child(
                make_ghost_button(
                    ("queueundo-retry-caps", session_ix),
                    t.tr("Retry", "重试"),
                    can_retry,
                )
                .when(can_retry, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ensure_queue_capabilities(session_ix, true, cx);
                    }))
                }),
            );
            return Some(render_status_card(
                t,
                narrow,
                StatusCard {
                    glyph: "AlertCircleIcon",
                    glyph_color: t.c("tone-amber"),
                    title: t
                        .tr("Could not check queue capabilities", "未能检查队列能力")
                        .to_owned(),
                    detail: Some(error_label(code, t).to_owned()),
                    detail_color: t.c("composer-muted"),
                    actions: btns,
                },
            ));
        }

        None
    }

    fn queue_undo_bar(&self, session_ix: usize, width: f32, cx: &mut Context<Self>) -> Option<Div> {
        self.live.as_ref()?;
        let session = self.sessions.get(session_ix)?;
        let session_key = live_session_key(session)?;
        let row_state = self.live_queueundo.row_for(session_ix, session_key)?;
        if !row_state.has_undo_bar() {
            return None;
        }

        let t = self.theme;
        let focused = self.active == session_ix;
        let ready = self.services_ready();
        let busy = row_state.pending.is_some();
        let narrow = width < NARROW_BAR_WIDTH;
        let interactive = focused && ready && !busy;

        let make_ghost_button = |id: (&'static str, usize), label: &'static str, enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(7.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    t.c("composer-muted")
                } else {
                    t.c("composer-muted").opacity(0.55)
                })
                .when(enabled, |d| {
                    d.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(t.c("composer-chip-hover"))
                                .text_color(t.c("composer-ink"))
                        })
                        .focus_visible(|s| {
                            s.bg(t.c("control-on-tint"))
                                .border_1()
                                .border_color(t.c("focus-ring-color"))
                        })
                })
                .child(label)
        };

        let make_undo_button = |id: (&'static str, usize), label: &'static str, enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(8.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .bg(if enabled {
                    t.c("bg-selected")
                } else {
                    t.c("bg-selected").opacity(0.55)
                })
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    t.c("composer-ink")
                } else {
                    t.c("composer-muted")
                })
                .when(enabled, |d| {
                    d.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("composer-chip-hover")))
                        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                })
                .child(icon(
                    "ArrowTurnBackwardIcon",
                    13.,
                    if enabled {
                        t.c("composer-ink")
                    } else {
                        t.c("composer-muted")
                    },
                ))
                .child(label)
        };

        let make_dismiss_icon = |id: (&'static str, usize), enabled: bool| {
            let label = t.tr("Dismiss", "关闭");
            row()
                .id(id)
                .size(px(24.))
                .rounded(px(6.))
                .justify_center()
                .flex_shrink_0()
                .when(enabled, |d| {
                    d.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .focus_visible(|s| {
                            s.bg(t.c("control-on-tint"))
                                .border_1()
                                .border_color(t.c("focus-ring-color"))
                        })
                })
                .child(icon(
                    "Cancel01Icon",
                    13.,
                    if enabled {
                        t.c("composer-muted")
                    } else {
                        t.c("composer-muted").opacity(0.5)
                    },
                ))
        };

        let (glyph, glyph_color, title, detail, detail_color, actions) = if let Some(pending) =
            &row_state.pending
        {
            let text = match pending.op {
                PendingOp::Remove { .. } => t.tr("Removing queued message…", "正在移出排队消息…"),
                PendingOp::Restore { .. } => t.tr("Restoring queued message…", "正在恢复排队消息…"),
                PendingOp::Discard { .. } => t.tr("Finishing removal…", "正在清理已移出消息…"),
            };
            (
                "ArrowTurnBackwardIcon",
                t.c("composer-muted"),
                text.to_owned(),
                None,
                t.c("composer-muted"),
                row().flex_shrink_0(),
            )
        } else if let Some(feedback) = &row_state.feedback {
            match feedback {
                Feedback::RemoveFailed { entry, code } => {
                    let can_retry = interactive
                        && row_state.send_pending.is_none()
                        && session.queue.items.iter().any(|item| item.entry == *entry)
                        && !session.queue.editing.contains_key(entry);
                    let retry_entry = entry.clone();
                    let mut btns = row().gap(px(4.)).flex_shrink_0();
                    if can_retry {
                        btns = btns.child(
                            make_ghost_button(
                                ("queueundo-retry-remove", session_ix),
                                t.tr("Retry", "重试"),
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_queued_with_undo(session_ix, &retry_entry, cx);
                                },
                            )),
                        );
                    }
                    btns =
                        btns.child(
                            make_dismiss_icon(("queueundo-dismiss-error", session_ix), focused)
                                .when(focused, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_queue_undo_feedback(session_ix, cx);
                                    }))
                                }),
                        );
                    (
                        "AlertCircleIcon",
                        t.c("danger"),
                        t.tr("Remove failed", "移出失败").to_owned(),
                        Some(error_label(code, t).to_owned()),
                        t.c("danger"),
                        btns,
                    )
                }
                Feedback::RestoreFailed { code, retryable } => {
                    let can_retry = *retryable && interactive && row_state.held.is_some();
                    let mut btns = row().gap(px(4.)).flex_shrink_0();
                    if can_retry {
                        btns = btns.child(
                            make_undo_button(
                                ("queueundo-retry-restore", session_ix),
                                t.tr("Retry undo", "重试撤销"),
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.restore_queued_undo(session_ix, cx);
                                },
                            )),
                        );
                    }
                    let has_held = row_state.held.is_some();
                    btns = btns.child(
                        make_dismiss_icon(
                            ("queueundo-dismiss-restore", session_ix),
                            focused && (!has_held || ready),
                        )
                        .when(focused && (!has_held || ready), |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if has_held {
                                    this.discard_queued_undo(session_ix, cx);
                                } else {
                                    this.dismiss_queue_undo_feedback(session_ix, cx);
                                }
                            }))
                        }),
                    );
                    (
                        "AlertCircleIcon",
                        t.c("danger"),
                        t.tr("Undo failed", "撤销失败").to_owned(),
                        Some(error_label(code, t).to_owned()),
                        t.c("danger"),
                        btns,
                    )
                }
                Feedback::RestoreExpired => {
                    let btns =
                        row().gap(px(4.)).flex_shrink_0().child(
                            make_dismiss_icon(("queueundo-dismiss-expired", session_ix), focused)
                                .when(focused, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_queue_undo_feedback(session_ix, cx);
                                    }))
                                }),
                        );
                    (
                        "AlertCircleIcon",
                        t.c("tone-amber"),
                        t.tr("Undo window expired", "撤销窗口已过期").to_owned(),
                        Some(
                            t.tr(
                                "The removed message can no longer be restored.",
                                "已移出的排队消息无法再恢复。",
                            )
                            .to_owned(),
                        ),
                        t.c("composer-muted"),
                        btns,
                    )
                }
                Feedback::DiscardFailed { code } => {
                    let mut btns = row().gap(px(4.)).flex_shrink_0();
                    if interactive && row_state.held.is_some() {
                        btns = btns.child(
                            make_undo_button(
                                ("queueundo-restore-after-discard", session_ix),
                                t.tr("Undo", "撤销"),
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.restore_queued_undo(session_ix, cx);
                                },
                            )),
                        );
                    }
                    btns =
                        btns.child(
                            make_dismiss_icon(("queueundo-retry-discard", session_ix), focused)
                                .when(focused, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.discard_queued_undo(session_ix, cx);
                                    }))
                                }),
                        );
                    (
                        "AlertCircleIcon",
                        t.c("danger"),
                        t.tr("Could not clear removed item", "未能清理已移出项")
                            .to_owned(),
                        Some(error_label(code, t).to_owned()),
                        t.c("danger"),
                        btns,
                    )
                }
                Feedback::CleanupFailed => {
                    let btns =
                        row().gap(px(4.)).flex_shrink_0().child(
                            make_dismiss_icon(("queueundo-dismiss-cleanup", session_ix), focused)
                                .when(focused, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_queue_undo_feedback(session_ix, cx);
                                    }))
                                }),
                        );
                    (
                        "AlertCircleIcon",
                        t.c("tone-amber"),
                        t.tr("Could not finish queue cleanup", "未能完成排队残留清理")
                            .to_owned(),
                        Some(
                            t.tr(
                                "The removed message is no longer restorable, and host cleanup failed.",
                                "已移出的消息无法再撤销，主机清理残留失败。",
                            )
                            .to_owned(),
                        ),
                        t.c("composer-muted"),
                        btns,
                    )
                }
                Feedback::Disconnected => {
                    let btns = row().gap(px(4.)).flex_shrink_0().child(
                        make_dismiss_icon(("queueundo-dismiss-disconnected", session_ix), focused)
                            .when(focused, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.dismiss_queue_undo_feedback(session_ix, cx);
                                }))
                            }),
                    );
                    (
                        "AlertCircleIcon",
                        t.c("danger"),
                        t.tr("Local services disconnected", "本机服务已断开")
                            .to_owned(),
                        Some(
                            t.tr(
                                "Reconnect before modifying or undoing queued messages.",
                                "请先重新连接本机服务，再操作或撤销排队消息。",
                            )
                            .to_owned(),
                        ),
                        t.c("danger"),
                        btns,
                    )
                }
            }
        } else if let Some(held) = &row_state.held {
            let btns = row()
                .gap(px(4.))
                .flex_shrink_0()
                .child(
                    make_undo_button(
                        ("queueundo-restore", session_ix),
                        t.tr("Undo", "撤销"),
                        interactive,
                    )
                    .when(interactive, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.restore_queued_undo(session_ix, cx);
                        }))
                    }),
                )
                .child(
                    make_dismiss_icon(("queueundo-discard", session_ix), interactive).when(
                        interactive,
                        |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.discard_queued_undo(session_ix, cx);
                            }))
                        },
                    ),
                );
            let note = if !ready {
                Some(
                    t.tr(
                        "Local services disconnected. Reconnect before undoing.",
                        "本机服务已断开，重连前无法撤销。",
                    )
                    .to_owned(),
                )
            } else {
                Some(held_sub_note(held, t))
            };
            (
                "ArrowTurnBackwardIcon",
                t.c("composer-muted"),
                t.tr("Removed queued message", "已移出排队消息").to_owned(),
                note,
                if ready {
                    t.c("composer-muted")
                } else {
                    t.c("danger")
                },
                btns,
            )
        } else {
            return None;
        };

        Some(render_status_card(
            t,
            narrow,
            StatusCard {
                glyph,
                glyph_color,
                title,
                detail,
                detail_color,
                actions,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_needs_steering_capabilities_before_the_first_message_is_queued() {
        let mut session = Session::new(String::new(), "Test", "CodexMark", vec![]);
        assert!(!needs_queue_actions(&session, true));
        session.running = true;
        assert!(needs_queue_actions(&session, true));
        assert!(!needs_queue_actions(&session, false));
        session.queue.items.push(crate::queue::Item {
            entry: "entry".into(),
            text: "test".into(),
            editable: true,
        });
        assert!(needs_queue_actions(&session, false));
        session.waiting = true;
        assert!(!needs_queue_actions(&session, true));
        assert!(!needs_queue_actions(&session, false));
    }

    fn handle_a() -> String {
        "a".repeat(48)
    }

    fn handle_b() -> String {
        "b".repeat(48)
    }

    #[test]
    fn remove_hold_and_restore_lifecycle_updates_row_state() {
        let mut state = State::default();
        assert!(state.begin_remove(0, "sess-1", "item-1".into(), 11));
        assert!(state.is_entry_busy(0, "sess-1", "item-1"));
        assert!(!state.begin_remove(0, "sess-1", "item-2".into(), 12));

        assert!(state.apply_response(
            0,
            11,
            Some("sess-1"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 2,
            })),
        ));
        assert!(!state.is_entry_busy(0, "sess-1", "item-1"));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));

        assert!(state.begin_restore(0, "sess-1", handle_a(), 13));
        assert!(state.apply_response(
            0,
            13,
            Some("sess-1"),
            Ok(json!({
                "kind": "restored",
                "handle": handle_a(),
                "restored": true,
            })),
        ));
        assert!(state.row_for(0, "sess-1").is_none());
    }

    #[test]
    fn stale_tokens_and_session_switches_are_rejected() {
        let mut state = State::default();
        assert!(state.begin_remove(1, "sess-old", "item-1".into(), 21));
        assert!(!state.apply_response(
            1,
            99,
            Some("sess-old"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 0,
            })),
        ));
        assert!(state.is_undo_busy(1, "sess-old"));

        assert!(state.apply_response(
            1,
            21,
            Some("sess-new"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 0,
            })),
        ));
        assert!(state.row_for(1, "sess-new").is_none());
        assert!(state.row_for(1, "sess-old").is_none());
    }

    #[test]
    fn transient_restore_error_stays_retryable_while_expired_or_permanent_clears_handle() {
        let mut state = State::default();
        assert!(state.begin_remove(0, "sess-1", "item-1".into(), 1));
        assert!(state.apply_response(
            0,
            1,
            Some("sess-1"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 1,
            })),
        ));

        assert!(state.begin_restore(0, "sess-1", handle_a(), 2));
        assert!(state.apply_response(0, 2, Some("sess-1"), Err("session_busy".into())));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));
        assert_eq!(
            state.row_for(0, "sess-1").unwrap().feedback,
            Some(Feedback::RestoreFailed {
                code: "session_busy".into(),
                retryable: true,
            })
        );

        assert!(state.begin_restore(0, "sess-1", handle_a(), 3));
        assert!(state.apply_response(
            0,
            3,
            Some("sess-1"),
            Ok(json!({
                "kind": "restored",
                "handle": handle_a(),
                "restored": false,
            })),
        ));
        assert!(state.active_handle(0, "sess-1").is_none());
        assert_eq!(
            state.row_for(0, "sess-1").unwrap().feedback,
            Some(Feedback::RestoreExpired)
        );
    }

    #[test]
    fn expired_push_event_clears_matching_handle_without_touching_others() {
        let mut state = State::default();
        assert!(state.begin_remove(0, "sess-1", "item-1".into(), 5));
        assert!(state.apply_response(
            0,
            5,
            Some("sess-1"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 0,
            })),
        ));

        assert!(!state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "expired", "handle": handle_b() })),
        ));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));

        assert!(state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "expired", "handle": handle_a() })),
        ));
        assert!(state.row_for(0, "sess-1").is_none());
    }

    #[test]
    fn remove_failure_and_discard_failure_never_pretend_success() {
        let mut state = State::default();
        assert!(state.begin_remove(2, "sess-2", "item-9".into(), 7));
        assert!(state.apply_response(2, 7, Some("sess-2"), Err("unqueue_failed".into())));
        assert!(state.active_handle(2, "sess-2").is_none());
        assert_eq!(
            state.row_for(2, "sess-2").unwrap().feedback,
            Some(Feedback::RemoveFailed {
                entry: "item-9".into(),
                code: "unqueue_failed".into(),
            })
        );

        assert!(state.clear_feedback(2, "sess-2"));
        assert!(state.row_for(2, "sess-2").is_none());

        assert!(state.begin_remove(2, "sess-2", "item-9".into(), 8));
        assert!(state.apply_response(
            2,
            8,
            Some("sess-2"),
            Ok(json!({
                "kind": "removed",
                "handle": "not-a-valid-handle",
                "windowMs": 8000,
                "attachmentCount": 0,
            })),
        ));
        assert!(state.active_handle(2, "sess-2").is_none());
        assert_eq!(
            state.row_for(2, "sess-2").unwrap().feedback,
            Some(Feedback::RemoveFailed {
                entry: "item-9".into(),
                code: "request_failed".into(),
            })
        );
    }

    #[test]
    fn steer_and_send_now_respect_capabilities_and_preserve_active_undo_window() {
        let mut state = State::default();
        // Establish an active undo hold first.
        assert!(state.begin_remove(0, "sess-1", "item-1".into(), 10));
        assert!(state.apply_response(
            0,
            10,
            Some("sess-1"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 1,
            })),
        ));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));

        // Load capabilities: steering supported.
        assert!(state.needs_capabilities(0, "sess-1", "codex"));
        assert!(state.begin_capabilities(0, "sess-1", "codex".into(), 11));
        assert!(!state.needs_capabilities(0, "sess-1", "codex"));
        assert!(state.apply_response(
            0,
            11,
            Some("sess-1"),
            Ok(json!({
                "kind": "capabilities",
                "agentId": "codex",
                "steering": true,
                "canInterruptOrSteer": true,
                "heldOutside": false,
                "activeRunning": true,
            })),
        ));
        assert!(state.allows_immediate_send(0, "sess-1", "codex", ImmediateMode::Steer));
        assert!(state.allows_immediate_send(0, "sess-1", "codex", ImmediateMode::SendNow));
        // Wrong agent id is refused.
        assert!(!state.allows_immediate_send(0, "sess-1", "claude-code", ImmediateMode::Steer));

        // Trigger steer on another item: blocks concurrent sends, never drops held undo.
        assert!(state.begin_send(0, "sess-1", "item-2".into(), ImmediateMode::Steer, 12));
        assert!(state.is_entry_busy(0, "sess-1", "item-2"));
        assert!(!state.begin_send(0, "sess-1", "item-3".into(), ImmediateMode::Steer, 13));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));

        // Failure surfaces send_feedback and marks caps dirty on conflict, while undo handle remains.
        assert!(state.apply_response(0, 12, Some("sess-1"), Err("conflict".into())));
        assert!(!state.is_entry_busy(0, "sess-1", "item-2"));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));
        assert!(state.needs_capabilities(0, "sess-1", "codex"));
        assert_eq!(
            state.row_for(0, "sess-1").unwrap().send_feedback,
            Some(SendFeedback::Failed {
                entry: "item-2".into(),
                mode: ImmediateMode::Steer,
                code: "conflict".into(),
            })
        );

        // Retry steer succeeds and clears send_feedback while keeping undo handle intact.
        assert!(state.begin_send(0, "sess-1", "item-2".into(), ImmediateMode::Steer, 14));
        assert!(state.apply_response(
            0,
            14,
            Some("sess-1"),
            Ok(json!({ "kind": "steered", "entry": "item-2" })),
        ));
        assert!(state.row_for(0, "sess-1").unwrap().send_feedback.is_none());
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));
    }

    #[test]
    fn non_steering_and_held_outside_or_push_invalidation_update_eligibility() {
        let mut state = State::default();
        assert!(state.begin_capabilities(0, "sess-1", "opencode".into(), 20));
        assert!(state.apply_response(
            0,
            20,
            Some("sess-1"),
            Ok(json!({
                "kind": "capabilities",
                "agentId": "opencode",
                "steering": false,
                "canInterruptOrSteer": true,
                "heldOutside": false,
                "activeRunning": true,
            })),
        ));
        assert!(!state.allows_immediate_send(0, "sess-1", "opencode", ImmediateMode::Steer));
        assert!(state.allows_immediate_send(0, "sess-1", "opencode", ImmediateMode::SendNow));

        // Push invalidation marks capabilities dirty for refresh without clearing held state.
        assert!(state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "capabilitiesChanged" })),
        ));
        assert!(state.needs_capabilities(0, "sess-1", "opencode"));

        // Re-loaded as heldOutside: blocks both steer and sendNow.
        assert!(state.begin_capabilities(0, "sess-1", "opencode".into(), 21));
        assert!(state.apply_response(
            0,
            21,
            Some("sess-1"),
            Ok(json!({
                "kind": "capabilities",
                "agentId": "opencode",
                "steering": true,
                "canInterruptOrSteer": false,
                "heldOutside": true,
                "activeRunning": true,
            })),
        ));
        assert!(!state.allows_immediate_send(0, "sess-1", "opencode", ImmediateMode::Steer));
        assert!(!state.allows_immediate_send(0, "sess-1", "opencode", ImmediateMode::SendNow));
    }

    #[test]
    fn empty_composer_shortcut_matches_upstream_and_handles_windows_enter() {
        let (mod_enter_spec, mod_shift_enter_spec, mod_alt_enter_spec) =
            if cfg!(target_os = "macos") {
                ("cmd-enter", "cmd-shift-enter", "cmd-alt-enter")
            } else {
                ("ctrl-enter", "ctrl-shift-enter", "ctrl-alt-enter")
            };
        let mut mod_enter = Keystroke::parse(mod_enter_spec).unwrap();
        let mut mod_shift_enter = Keystroke::parse(mod_shift_enter_spec).unwrap();
        if cfg!(windows) {
            // Windows native Enter drops key_char; keys::is_ime_preedit must not misclassify it.
            mod_enter.key_char = None;
            mod_shift_enter.key_char = None;
        }
        let mod_alt_enter = Keystroke::parse(mod_alt_enter_spec).unwrap();
        let plain_enter = Keystroke::parse("enter").unwrap();

        // Mod+Enter matches across all send settings, including Windows key_char=None.
        assert!(is_queue_send_now_shortcut(&mod_enter, false, true, true));
        assert!(is_queue_send_now_shortcut(&mod_enter, false, false, false));
        // Held repeat is rejected.
        assert!(!is_queue_send_now_shortcut(&mod_enter, true, true, true));
        // Mod+Shift+Enter matches ONLY when sendKey=mod-enter (!send_with_enter) & runningSend=queue.
        assert!(is_queue_send_now_shortcut(
            &mod_shift_enter,
            false,
            false,
            true
        ));
        assert!(!is_queue_send_now_shortcut(
            &mod_shift_enter,
            false,
            true,
            true
        ));
        assert!(!is_queue_send_now_shortcut(
            &mod_shift_enter,
            false,
            false,
            false
        ));
        // Plain Enter and Alt+Mod+Enter never match.
        assert!(!is_queue_send_now_shortcut(&plain_enter, false, true, true));
        assert!(!is_queue_send_now_shortcut(
            &mod_alt_enter,
            false,
            false,
            true
        ));
    }

    #[test]
    fn first_sendable_target_shares_inflight_and_rejects_dirty_or_empty_target() {
        let mut state = State::default();
        assert!(state.begin_capabilities(0, "sess-1", "codex".into(), 30));
        assert!(state.apply_response(
            0,
            30,
            Some("sess-1"),
            Ok(json!({
                "kind": "capabilities",
                "agentId": "codex",
                "steering": true,
                "canInterruptOrSteer": true,
                "heldOutside": false,
                "activeRunning": true,
                "firstSendableEntry": "item-user-2",
            })),
        ));
        assert_eq!(
            state.first_sendable_target(0, "sess-1", "codex"),
            Some(("item-user-2".into(), ImmediateMode::Steer))
        );

        // Starting a send blocks both keyboard and button until settled.
        assert!(state.begin_send(0, "sess-1", "item-user-2".into(), ImmediateMode::Steer, 31));
        assert_eq!(state.first_sendable_target(0, "sess-1", "codex"), None);
        assert!(state.apply_response(
            0,
            31,
            Some("sess-1"),
            Ok(json!({ "kind": "steered", "entry": "item-user-2" })),
        ));

        // Capabilities invalidation blocks shortcut until fresh snapshot arrives.
        assert!(state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "capabilitiesChanged" })),
        ));
        assert_eq!(state.first_sendable_target(0, "sess-1", "codex"), None);

        // Null firstSendableEntry (e.g. only kettu/approval/subagent-ended rows) returns None.
        assert!(state.begin_capabilities(0, "sess-1", "codex".into(), 32));
        assert!(state.apply_response(
            0,
            32,
            Some("sess-1"),
            Ok(json!({
                "kind": "capabilities",
                "agentId": "codex",
                "steering": true,
                "canInterruptOrSteer": true,
                "heldOutside": false,
                "activeRunning": true,
                "firstSendableEntry": null,
            })),
        ));
        assert_eq!(state.first_sendable_target(0, "sess-1", "codex"), None);
    }

    #[test]
    fn cleanup_failed_push_shows_fixed_feedback_for_same_session_and_rejects_malformed_or_rebound()
    {
        let mut state = State::default();

        // 1. Same-session expiry followed by cleanupFailed surfaces fixed CleanupFailed feedback
        // even after expired pruned the otherwise-empty row.
        assert!(state.begin_remove(0, "sess-1", "item-1".into(), 40));
        assert!(state.apply_response(
            0,
            40,
            Some("sess-1"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_a(),
                "windowMs": 8000,
                "attachmentCount": 1,
            })),
        ));
        assert!(state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "expired", "handle": handle_a() })),
        ));
        assert!(state.row_for(0, "sess-1").is_none());

        // Malformed pushes (arbitrary error text, missing error, extra fields) are rejected
        // without consuming or mutating state.
        assert!(!state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "cleanupFailed", "error": "raw host secret error" })),
        ));
        assert!(!state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "cleanupFailed" })),
        ));
        assert!(!state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(
                json!({ "kind": "cleanupFailed", "error": "cleanup_failed", "sessionId": "sess-1" })
            ),
        ));
        assert!(state.row_for(0, "sess-1").is_none());

        // Valid fixed cleanupFailed attaches CleanupFailed to sess-1 and can be dismissed cleanly.
        assert!(state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "cleanupFailed", "error": "cleanup_failed" })),
        ));
        assert_eq!(
            state.row_for(0, "sess-1").unwrap().feedback,
            Some(Feedback::CleanupFailed)
        );
        assert!(state.clear_feedback(0, "sess-1"));
        assert!(state.row_for(0, "sess-1").is_none());

        // 2. Session switch/rebind during remove: cleanupFailed + conflict never pollute sess-new.
        assert!(state.begin_remove(1, "sess-old", "item-2".into(), 41));
        assert!(state.apply_response(
            1,
            0,
            Some("sess-new"),
            Ok(json!({ "kind": "cleanupFailed", "error": "cleanup_failed" })),
        ));
        assert!(state.row_for(1, "sess-new").is_none());
        assert!(state.row_for(1, "sess-old").is_none());
        // Subsequent conflict reply for the dropped token is safely ignored.
        assert!(!state.apply_response(1, 41, Some("sess-new"), Err("conflict".into())));
        assert!(state.row_for(1, "sess-new").is_none());

        // 3. Session switch after expired: cleanupFailed does not pollute sess-new.
        assert!(state.begin_remove(2, "sess-old", "item-3".into(), 42));
        assert!(state.apply_response(
            2,
            42,
            Some("sess-old"),
            Ok(json!({
                "kind": "removed",
                "handle": handle_b(),
                "windowMs": 8000,
                "attachmentCount": 0,
            })),
        ));
        assert!(state.apply_response(
            2,
            0,
            Some("sess-old"),
            Ok(json!({ "kind": "expired", "handle": handle_b() })),
        ));
        assert!(!state.apply_response(
            2,
            0,
            Some("sess-new"),
            Ok(json!({ "kind": "cleanupFailed", "error": "cleanup_failed" })),
        ));
        assert!(state.row_for(2, "sess-new").is_none());

        // 4. Unrelated row with no prior queueundo state ignores stray cleanupFailed pushes.
        assert!(!state.apply_response(
            9,
            0,
            Some("sess-fresh"),
            Ok(json!({ "kind": "cleanupFailed", "error": "cleanup_failed" })),
        ));
        assert!(state.row_for(9, "sess-fresh").is_none());
    }
}
