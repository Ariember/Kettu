//! Live queued-message undo state, wire protocol decoding, and composer tray bar
//! for GPUI `--live` mode (`sessions.unqueue(holdForUndo: true)`,
//! `sessions.restoreUnqueued`, `sessions.discardUnqueued`).
//!
//! Real host session/item credentials stay inside Node (`preview/live-queueundo.ts`).
//! The desktop UI only holds an opaque, expiring 48-hex handle per row and re-verifies
//! row binding, session key, and request token before updating or sending actions.
use std::collections::BTreeMap;

use gpui::{BoxShadow, Context, Div, FontWeight, Role, Window, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Session, Workbench,
    host::live,
    ui::{Theme, col, icon, row},
};

const NARROW_BAR_WIDTH: f32 = 420.;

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
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RowState {
    session_key: String,
    held: Option<HeldUndo>,
    pending: Option<PendingRequest>,
    feedback: Option<Feedback>,
}

impl RowState {
    fn is_empty(&self) -> bool {
        self.held.is_none() && self.pending.is_none() && self.feedback.is_none()
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WireResponse {
    #[serde(rename_all = "camelCase")]
    Removed {
        handle: String,
        window_ms: u64,
        #[serde(default)]
        attachment_count: usize,
    },
    Restored {
        handle: String,
        #[serde(default)]
        restored: bool,
    },
    Discarded {
        #[serde(default)]
        handle: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WirePushEvent {
    Expired { handle: String },
}

#[derive(Default)]
pub(crate) struct State {
    rows: BTreeMap<usize, RowState>,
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
        }
        self.rows.entry(id).or_insert_with(|| RowState {
            session_key: session_key.to_owned(),
            held: None,
            pending: None,
            feedback: None,
        })
    }

    fn prune_if_empty(&mut self, id: usize) {
        if self.rows.get(&id).is_some_and(RowState::is_empty) {
            self.rows.remove(&id);
        }
    }

    fn is_busy(&self, id: usize, session_key: &str) -> bool {
        self.row_for(id, session_key)
            .is_some_and(|row| row.pending.is_some())
    }

    fn is_entry_removing(&self, id: usize, session_key: &str, entry: &str) -> bool {
        self.row_for(id, session_key).is_some_and(|row| {
            matches!(
                row.pending.as_ref().map(|pending| &pending.op),
                Some(PendingOp::Remove { entry: active }) if active == entry
            )
        })
    }

    fn active_handle(&self, id: usize, session_key: &str) -> Option<&str> {
        self.row_for(id, session_key)
            .and_then(|row| row.held.as_ref())
            .filter(|held| held.session_key == session_key)
            .map(|held| held.handle.as_str())
    }

    fn begin_remove(&mut self, id: usize, session_key: &str, entry: String, token: u32) -> bool {
        if token == 0 || self.is_busy(id, session_key) {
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
        if token == 0 || self.is_busy(id, session_key) {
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
        if token == 0 || self.is_busy(id, session_key) {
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
        let Ok(WirePushEvent::Expired { handle }) = serde_json::from_value(value) else {
            return false;
        };
        if !is_valid_hex48(&handle) {
            return false;
        }
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if bound_session_key != Some(row.session_key.as_str()) {
            self.rows.remove(&id);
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
        if matches!(
            row.feedback,
            Some(Feedback::RestoreFailed {
                retryable: true,
                ..
            })
        ) {
            row.feedback = Some(Feedback::RestoreExpired);
        }
        self.prune_if_empty(id);
        true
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
            "Another queue operation is already in progress.",
            "当前有队列操作正在进行，请稍候重试。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "Session is not active. Reopen it before updating the queue.",
            "会话未处于活动状态，请重新打开后再操作队列。",
        ),
        "operation_restricted" => t.tr(
            "This queued message cannot be updated right now.",
            "当前无法操作这条排队消息。",
        ),
        "unqueue_failed" => t.tr(
            "Could not update the queued message. Try again.",
            "未能更新该排队消息，请重试。",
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

impl Workbench {
    pub(crate) fn is_queue_entry_busy_undo(&self, session_ix: usize, entry: &str) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(session_key) = self.sessions.get(session_ix).and_then(live_session_key) else {
            return false;
        };
        self.live_queueundo
            .is_entry_removing(session_ix, session_key, entry)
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
        if self.live_queueundo.is_busy(session_ix, &session_key) {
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
        if self.live_queueundo.is_busy(session_ix, &session_key) {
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
        if self.live_queueundo.is_busy(session_ix, &session_key) {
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

    pub(crate) fn queue_undo_bar(
        &self,
        session_ix: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.live.as_ref()?;
        let session = self.sessions.get(session_ix)?;
        let session_key = live_session_key(session)?;
        let row_state = self.live_queueundo.row_for(session_ix, session_key)?;
        if row_state.is_empty() {
            return None;
        }

        let t = self.theme;
        let focused = self.active == session_ix;
        let ready = self.services_ready();
        let busy = row_state.pending.is_some();
        let narrow = width < NARROW_BAR_WIDTH;
        let interactive = focused && ready && !busy;

        let shadow = vec![
            BoxShadow::new(px(0.), px(0.), t.c("composer-line-strong")).spread_radius(px(0.5)),
            BoxShadow::new(
                px(0.),
                px(1.),
                t.c("canvas-ink").opacity(if t.dark { 0.4 } else { 0.05 }),
            )
            .blur_radius(px(1.)),
        ];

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

        let card = div()
            .min_w_0()
            .rounded(px(10.))
            .bg(t.c("composer-bg"))
            .shadow(shadow)
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(t.c("composer-ink"));

        if narrow {
            Some(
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
                ),
            )
        } else {
            Some(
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
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(state.is_entry_removing(0, "sess-1", "item-1"));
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
        assert!(!state.is_entry_removing(0, "sess-1", "item-1"));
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
        // Wrong token is ignored.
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
        assert!(state.is_busy(1, "sess-old"));

        // Session switch on row 1 drops the old row state instead of binding to sess-new.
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

        // Transient host failure keeps handle retryable.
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

        // Host reporting restored: false marks expired and clears handle.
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

        // Unrelated handle expiry is ignored.
        assert!(!state.apply_response(
            0,
            0,
            Some("sess-1"),
            Ok(json!({ "kind": "expired", "handle": handle_b() })),
        ));
        assert_eq!(state.active_handle(0, "sess-1"), Some(handle_a().as_str()));

        // Matching handle expiry clears row state cleanly.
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

        // Explicit dismiss clears remove error feedback.
        assert!(state.clear_feedback(2, "sess-2"));
        assert!(state.row_for(2, "sess-2").is_none());

        // Malformed handle in removed reply is rejected instead of storing an unsafe handle.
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
}
