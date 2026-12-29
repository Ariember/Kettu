//! Live session interruption recovery state, service responses, and composer tray UI
//! for GPUI `--live` mode (`sessions.resumeInterrupted`, `sessions.dismissInterrupted`).
mod returned;

use std::collections::BTreeMap;

use gpui::{Context, Div, FontWeight, Role, Stateful, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Session, Workbench,
    host::live::{self, Status as LiveStatus},
    ui::{Theme, col, icon, row},
};

const NARROW_TRAY_WIDTH: f32 = 460.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InterruptionReason {
    Update,
    #[default]
    Restart,
    Crash,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Interruption {
    pub(crate) at: i64,
    pub(crate) reason: InterruptionReason,
    #[serde(default)]
    pub(crate) waiting_for_user: bool,
    #[serde(default)]
    pub(crate) waiting_background: bool,
    #[serde(default)]
    pub(crate) from_version: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum RecoveryAction {
    Resume,
    Dismiss,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InterruptionKey {
    session_key: String,
    at: i64,
    reason: InterruptionReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingRequest {
    token: u32,
    action: RecoveryAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RecoveryFeedback {
    NotResumed,
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RowState {
    target: InterruptionKey,
    confirming_resume: bool,
    pending: Option<PendingRequest>,
    last_action: Option<RecoveryAction>,
    error: Option<RecoveryFeedback>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryResponse {
    action: RecoveryAction,
    at: i64,
    #[serde(default)]
    resumed: bool,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    already_cleared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseOutcome {
    Ignored,
    ClearInterruption,
    Updated,
}

#[derive(Default)]
pub(crate) struct State {
    rows: BTreeMap<usize, RowState>,
    returned: returned::ReturnedState,
}

impl State {
    fn row_for(&self, id: usize, key: &InterruptionKey) -> Option<&RowState> {
        self.rows.get(&id).filter(|row| row.target == *key)
    }

    fn is_busy(&self, id: usize) -> bool {
        self.rows.get(&id).is_some_and(|row| row.pending.is_some())
    }

    fn begin_confirm(&mut self, id: usize, target: InterruptionKey) -> bool {
        if self.is_busy(id) {
            return false;
        }
        self.rows.insert(
            id,
            RowState {
                target,
                confirming_resume: true,
                pending: None,
                last_action: Some(RecoveryAction::Resume),
                error: None,
            },
        );
        true
    }

    fn cancel_confirm(&mut self, id: usize, target: &InterruptionKey) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target || row.pending.is_some() || !row.confirming_resume {
            return false;
        }
        row.confirming_resume = false;
        if row.error.is_none() {
            self.rows.remove(&id);
        }
        true
    }

    fn begin_request(
        &mut self,
        id: usize,
        target: InterruptionKey,
        action: RecoveryAction,
        token: u32,
    ) -> bool {
        if token == 0 || self.is_busy(id) {
            return false;
        }
        self.rows.insert(
            id,
            RowState {
                target,
                confirming_resume: false,
                pending: Some(PendingRequest { token, action }),
                last_action: Some(action),
                error: None,
            },
        );
        true
    }

    fn record_send_failure(
        &mut self,
        id: usize,
        target: InterruptionKey,
        action: RecoveryAction,
        code: &str,
    ) {
        self.rows.insert(
            id,
            RowState {
                target,
                confirming_resume: false,
                pending: None,
                last_action: Some(action),
                error: Some(RecoveryFeedback::Code(code.to_owned())),
            },
        );
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        bound_session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> ResponseOutcome {
        if token == 0 {
            return ResponseOutcome::Ignored;
        }
        let Some(pending) = self.rows.get(&id).and_then(|row| row.pending) else {
            return ResponseOutcome::Ignored;
        };
        if pending.token != token {
            return ResponseOutcome::Ignored;
        }
        let Some(row) = self.rows.get_mut(&id) else {
            return ResponseOutcome::Ignored;
        };
        if bound_session_key != Some(row.target.session_key.as_str()) {
            self.rows.remove(&id);
            return ResponseOutcome::Ignored;
        }

        row.pending = None;
        row.confirming_resume = false;

        match result {
            Ok(value) => match serde_json::from_value::<RecoveryResponse>(value) {
                Ok(resp) if resp.action == pending.action && resp.at == row.target.at => {
                    if resp.already_cleared {
                        self.rows.remove(&id);
                        return ResponseOutcome::ClearInterruption;
                    }
                    match pending.action {
                        RecoveryAction::Resume => {
                            if resp.resumed {
                                self.rows.remove(&id);
                                ResponseOutcome::ClearInterruption
                            } else {
                                row.error = Some(RecoveryFeedback::NotResumed);
                                ResponseOutcome::Updated
                            }
                        }
                        RecoveryAction::Dismiss => {
                            if resp.dismissed {
                                self.rows.remove(&id);
                                ResponseOutcome::ClearInterruption
                            } else {
                                row.error = Some(RecoveryFeedback::Code("request_failed".into()));
                                ResponseOutcome::Updated
                            }
                        }
                    }
                }
                _ => {
                    row.error = Some(RecoveryFeedback::Code("request_failed".into()));
                    ResponseOutcome::Updated
                }
            },
            Err(code) => {
                let code = if code.trim().is_empty() {
                    "request_failed".to_owned()
                } else {
                    code
                };
                row.error = Some(RecoveryFeedback::Code(code));
                ResponseOutcome::Updated
            }
        }
    }
}

fn can_show_interruption(session: &Session) -> bool {
    if session.archived
        || session.running
        || !session.session_available()
        || !session.live.current()
        || session.live.changing()
        || session.live.session_key().is_none()
    {
        return false;
    }
    !matches!(
        session.host_info.status,
        Some(LiveStatus::Starting | LiveStatus::Running | LiveStatus::AwaitingPermission)
    )
}

fn can_resume_worktree(session: &Session) -> bool {
    !session
        .worktree
        .as_ref()
        .is_some_and(|wt| wt.state == "gone" || wt.state == "removed")
}

fn interruption_key(session: &Session) -> Option<(InterruptionKey, &Interruption)> {
    if !can_show_interruption(session) {
        return None;
    }
    let session_key = session.live.session_key()?;
    let interruption = session.host_info.interruption.as_ref()?;
    if interruption.at < 0 {
        return None;
    }
    Some((
        InterruptionKey {
            session_key: session_key.to_owned(),
            at: interruption.at,
            reason: interruption.reason,
        },
        interruption,
    ))
}

fn reason_title(reason: InterruptionReason, t: Theme) -> &'static str {
    match reason {
        InterruptionReason::Update => t.tr("Interrupted by update restart", "应用更新重启时已中断"),
        InterruptionReason::Crash => {
            t.tr("Interrupted by unexpected exit", "Kettu 异常退出时已中断")
        }
        InterruptionReason::Restart => t.tr("Interrupted by restart", "应用重启时已中断"),
    }
}

fn format_version_tag(version: &str) -> String {
    let trimmed = version.trim();
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        trimmed.to_owned()
    } else {
        format!("v{trimmed}")
    }
}

fn default_note(interruption: &Interruption, can_resume: bool, t: Theme) -> String {
    if !can_resume {
        return t
            .tr(
                "Worktree is gone. Dismiss to clear this notice.",
                "工作树已移除，无法继续执行，可忽略此提示。",
            )
            .to_owned();
    }
    let base = if interruption.waiting_for_user {
        t.tr(
            "It was waiting for your input · Continuing will resume execution",
            "退出前在等你确认或输入 · 恢复将继续执行",
        )
    } else if interruption.waiting_background {
        t.tr(
            "Background work was running · Review before continuing",
            "中断前有后台任务运行 · 确认进度后再继续执行",
        )
    } else {
        t.tr(
            "Review where it left off · Continuing will resume execution",
            "确认进度后再继续执行 · 恢复将继续执行",
        )
    };
    if interruption.reason == InterruptionReason::Update
        && let Some(version) = interruption
            .from_version
            .as_deref()
            .filter(|v| !v.trim().is_empty())
    {
        let tag = format_version_tag(version);
        if t.zh {
            return format!("从 {tag} 更新 · {base}");
        }
        return format!("From {tag} · {base}");
    }
    base.to_owned()
}

fn error_message(feedback: &RecoveryFeedback, t: Theme) -> &'static str {
    match feedback {
        RecoveryFeedback::NotResumed => t.tr(
            "Could not resume right now. Check the session status and retry.",
            "当前未能恢复执行，请核对会话状态后重试。",
        ),
        RecoveryFeedback::Code(code) => match code.as_str() {
            "conflict" => t.tr(
                "Session state changed. Review the latest state before retrying.",
                "会话状态已变化，请确认最新状态后再重试。",
            ),
            "operation_restricted" => t.tr(
                "This session cannot be resumed right now.",
                "当前会话暂时无法恢复执行。",
            ),
            "session_not_started" | "session_closed" => t.tr(
                "Session is not ready. Reopen it before continuing.",
                "会话尚未就绪，请重新打开后再操作。",
            ),
            "disconnected" => t.tr(
                "Local services are disconnected. Reconnect before retrying.",
                "本机服务已断开，请重新连接后再试。",
            ),
            "resume_failed" => t.tr(
                "Could not resume the interrupted session. Check the thread and retry.",
                "恢复中断会话失败，请核对会话记录后重试。",
            ),
            other => live::label(other, t),
        },
    }
}

impl Workbench {
    pub(crate) fn confirm_overview_recovery(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((expected, _)) = self.sessions.get(index).and_then(interruption_key) {
            self.begin_recovery_confirm(index, expected, cx);
        }
    }

    fn begin_recovery_confirm(
        &mut self,
        index: usize,
        expected: InterruptionKey,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some((current, _)) = interruption_key(session) else {
            return;
        };
        if current != expected || !can_resume_worktree(session) {
            return;
        }
        if self.live_recovery.begin_confirm(index, current) {
            cx.notify();
        }
    }

    fn cancel_recovery_confirm(
        &mut self,
        index: usize,
        expected: &InterruptionKey,
        cx: &mut Context<Self>,
    ) {
        if self.live_recovery.cancel_confirm(index, expected) {
            cx.notify();
        }
    }

    fn submit_recovery(
        &mut self,
        index: usize,
        expected: InterruptionKey,
        action: RecoveryAction,
        confirmed: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        if action == RecoveryAction::Resume && !confirmed {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some((current, _)) = interruption_key(session) else {
            return;
        };
        if current != expected {
            return;
        }
        if action == RecoveryAction::Resume && !can_resume_worktree(session) {
            return;
        }
        if self.live_recovery.is_busy(index) {
            return;
        }
        if !self.services_ready() {
            self.live_recovery
                .record_send_failure(index, current, action, "disconnected");
            cx.notify();
            return;
        }

        let payload = match action {
            RecoveryAction::Resume => json!({
                "action": "resume",
                "at": current.at,
                "reason": current.reason,
                "confirmed": true,
            }),
            RecoveryAction::Dismiss => json!({
                "action": "dismiss",
                "at": current.at,
                "reason": current.reason,
            }),
        };

        let Some(token) = self.send_service("recovery", index, payload, cx) else {
            self.live_recovery
                .record_send_failure(index, current, action, "disconnected");
            cx.notify();
            return;
        };

        if self
            .live_recovery
            .begin_request(index, current, action, token)
        {
            cx.notify();
        }
    }

    pub(crate) fn receive_recovery(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0 {
            self.receive_returned_event(id, result, cx);
            return;
        }
        if self.live_recovery.returned.owns_token(id, token) {
            self.receive_returned_response(id, token, result, cx);
            return;
        }
        let bound_key = self
            .sessions
            .get(id)
            .and_then(|session| session.live.session_key())
            .map(str::to_owned);
        let expected_target = self
            .live_recovery
            .rows
            .get(&id)
            .map(|row| row.target.clone());
        match self
            .live_recovery
            .apply_response(id, token, bound_key.as_deref(), result)
        {
            ResponseOutcome::Ignored => {}
            ResponseOutcome::ClearInterruption => {
                if let (Some(session), Some(target)) = (self.sessions.get_mut(id), expected_target)
                    && session.live.session_key() == Some(target.session_key.as_str())
                    && session
                        .host_info
                        .interruption
                        .as_ref()
                        .is_some_and(|item| item.at == target.at && item.reason == target.reason)
                {
                    session.host_info.interruption = None;
                }
                cx.notify();
            }
            ResponseOutcome::Updated => {
                cx.notify();
            }
        }
    }

    pub(crate) fn recovery_tray(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.live.as_ref()?;
        self.schedule_returned_preview(index, cx);
        let interruption = self.interruption_tray_card(index, width, cx);
        let returned = self.returned_tray_card(index, width, cx);
        if interruption.is_none() && returned.is_none() {
            return None;
        }
        Some(
            col()
                .min_w_0()
                .w_full()
                .p(px(4.))
                .gap(px(4.))
                .children(interruption)
                .children(returned),
        )
    }

    fn interruption_tray_card(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.live.as_ref()?;
        let session = self.sessions.get(index)?;
        let (key, interruption) = interruption_key(session)?;
        let t = self.theme;
        let focused = index == self.active;
        let ready = self.services_ready();
        let can_resume = can_resume_worktree(session);
        let row_state = self.live_recovery.row_for(index, &key);
        let pending = row_state.and_then(|state| state.pending);
        let busy = pending.is_some();
        let confirming =
            can_resume && !busy && row_state.is_some_and(|state| state.confirming_resume);
        let error = row_state.and_then(|state| state.error.as_ref());
        let failed_resume = error.is_some()
            && row_state.is_some_and(|state| state.last_action == Some(RecoveryAction::Resume));

        let title = reason_title(interruption.reason, t);
        let note_text = if !ready {
            t.tr(
                "Local services are disconnected. Reconnect before continuing.",
                "本机服务已断开，请重新连接后再操作。",
            )
            .to_owned()
        } else if let Some(feedback) = error {
            error_message(feedback, t).to_owned()
        } else if confirming {
            t.tr(
                "Continue this session? The agent will resume execution from where it left off.",
                "确认继续此会话？智能体将从中断处继续执行。",
            )
            .to_owned()
        } else {
            default_note(interruption, can_resume, t)
        };
        let note_color = if error.is_some() || !ready {
            t.c("danger")
        } else if confirming {
            t.c("tone-amber")
        } else {
            t.c("composer-muted")
        };

        let interactive = focused && ready && !busy;
        let narrow = width < NARROW_TRAY_WIDTH;

        let make_ghost_button = |id: (&'static str, usize), label: &'static str, enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(8.))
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

        let make_amber_button = |id: (&'static str, usize),
                                 glyph: Option<&'static str>,
                                 label: &'static str,
                                 enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(9.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .bg(if enabled {
                    t.c("tray-warn-bg")
                } else {
                    t.c("tray-warn-bg").opacity(0.6)
                })
                .border_1()
                .border_color(t.c("tone-amber-edge"))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    t.c("tray-warn-ink")
                } else {
                    t.c("tray-warn-ink").opacity(0.6)
                })
                .when(enabled, |d| {
                    d.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("tray-warn-hover")))
                        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                })
                .when_some(glyph, |d, name| {
                    d.child(icon(name, 12., t.c("tray-warn-ink")))
                })
                .child(label)
        };

        let actions = if confirming {
            let cancel_key = key.clone();
            let confirm_key = key.clone();
            row()
                .gap(px(6.))
                .flex_shrink_0()
                .justify_end()
                .child(
                    make_ghost_button(
                        ("recovery-cancel", index),
                        t.tr("Cancel", "取消"),
                        interactive,
                    )
                    .when(interactive, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.cancel_recovery_confirm(index, &cancel_key, cx);
                        }))
                    }),
                )
                .child(
                    make_amber_button(
                        ("recovery-confirm", index),
                        Some("PlayIcon"),
                        t.tr("Confirm continue", "确认继续"),
                        interactive,
                    )
                    .when(interactive, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.submit_recovery(
                                index,
                                confirm_key.clone(),
                                RecoveryAction::Resume,
                                true,
                                cx,
                            );
                        }))
                    }),
                )
        } else {
            let dismiss_key = key.clone();
            let resume_key = key;
            let dismiss_label = if matches!(
                pending,
                Some(PendingRequest {
                    action: RecoveryAction::Dismiss,
                    ..
                })
            ) {
                t.tr("Dismissing…", "正在忽略…")
            } else {
                t.tr("Dismiss", "忽略")
            };
            let continue_label = if matches!(
                pending,
                Some(PendingRequest {
                    action: RecoveryAction::Resume,
                    ..
                })
            ) {
                t.tr("Continuing…", "正在继续…")
            } else if failed_resume {
                t.tr("Retry", "重试")
            } else {
                t.tr("Continue", "继续执行")
            };
            let continue_icon = if matches!(
                pending,
                Some(PendingRequest {
                    action: RecoveryAction::Resume,
                    ..
                })
            ) {
                None
            } else if failed_resume {
                Some("RefreshIcon")
            } else {
                Some("PlayIcon")
            };
            row()
                .gap(px(6.))
                .flex_shrink_0()
                .justify_end()
                .child(
                    make_ghost_button(("recovery-dismiss", index), dismiss_label, interactive)
                        .when(interactive, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.submit_recovery(
                                    index,
                                    dismiss_key.clone(),
                                    RecoveryAction::Dismiss,
                                    false,
                                    cx,
                                );
                            }))
                        }),
                )
                .when(can_resume, |d| {
                    d.child(
                        make_amber_button(
                            ("recovery-continue", index),
                            continue_icon,
                            continue_label,
                            interactive,
                        )
                        .when(interactive, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.begin_recovery_confirm(index, resume_key.clone(), cx);
                            }))
                        }),
                    )
                })
        };

        let summary = row()
            .flex_1()
            .min_w_0()
            .items_start()
            .gap(px(8.))
            .child(div().pt(px(2.)).flex_shrink_0().child(icon(
                "AlertCircleIcon",
                15.,
                t.c("tone-amber"),
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("composer-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(note_color)
                            .child(note_text),
                    ),
            );

        let card = col()
            .id(("recovery-tray", index))
            .min_w_0()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(10.))
            .bg(t.c("tone-amber-fill"))
            .border_1()
            .border_color(t.c("tone-amber-edge"))
            .child(if narrow {
                col()
                    .min_w_0()
                    .w_full()
                    .gap(px(8.))
                    .child(summary)
                    .child(row().w_full().justify_end().child(actions))
            } else {
                row()
                    .min_w_0()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .child(summary)
                    .child(actions)
            });

        Some(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key(session_key: &str, at: i64, reason: InterruptionReason) -> InterruptionKey {
        InterruptionKey {
            session_key: session_key.to_owned(),
            at,
            reason,
        }
    }

    #[test]
    fn interruption_deserializes_wire_payload_and_defaults() {
        let full: Interruption = serde_json::from_value(json!({
            "at": 1_700_000_000_000_i64,
            "reason": "update",
            "waitingForUser": true,
            "waitingBackground": false,
            "fromVersion": "0.18.0"
        }))
        .expect("full interruption");
        assert_eq!(full.at, 1_700_000_000_000);
        assert_eq!(full.reason, InterruptionReason::Update);
        assert!(full.waiting_for_user);
        assert!(!full.waiting_background);
        assert_eq!(full.from_version.as_deref(), Some("0.18.0"));

        let minimal: Interruption = serde_json::from_value(json!({
            "at": 42,
            "reason": "crash"
        }))
        .expect("minimal interruption");
        assert_eq!(
            minimal,
            Interruption {
                at: 42,
                reason: InterruptionReason::Crash,
                waiting_for_user: false,
                waiting_background: false,
                from_version: None,
            }
        );
        assert_eq!(Interruption::default().reason, InterruptionReason::Restart);
    }

    #[test]
    fn state_guards_duplicates_stale_tokens_and_row_rebindings() {
        let mut state = State::default();
        let key_a = sample_key("sess-a", 1000, InterruptionReason::Restart);
        let key_b = sample_key("sess-b", 2000, InterruptionReason::Crash);

        assert!(state.begin_confirm(0, key_a.clone()));
        assert!(
            state
                .row_for(0, &key_a)
                .is_some_and(|r| r.confirming_resume)
        );
        assert!(state.row_for(0, &key_b).is_none());

        assert!(state.begin_request(0, key_a.clone(), RecoveryAction::Resume, 7));
        assert!(state.is_busy(0));
        // Duplicate click while in flight is rejected.
        assert!(!state.begin_request(0, key_a.clone(), RecoveryAction::Resume, 8));
        assert!(!state.begin_confirm(0, key_a.clone()));

        // Stale token is ignored without clearing in-flight state.
        assert_eq!(
            state.apply_response(
                0,
                6,
                Some("sess-a"),
                Ok(json!({ "action": "resume", "at": 1000, "resumed": true }))
            ),
            ResponseOutcome::Ignored
        );
        assert!(state.is_busy(0));

        // If row was rebound to another session before response returns, drop safely.
        assert_eq!(
            state.apply_response(
                0,
                7,
                Some("sess-b"),
                Ok(json!({ "action": "resume", "at": 1000, "resumed": true }))
            ),
            ResponseOutcome::Ignored
        );
        assert!(!state.is_busy(0));
    }

    #[test]
    fn state_handles_not_resumed_already_cleared_and_errors() {
        let mut state = State::default();
        let key = sample_key("sess-a", 1000, InterruptionReason::Update);

        assert!(state.begin_request(1, key.clone(), RecoveryAction::Resume, 11));
        assert_eq!(
            state.apply_response(
                1,
                11,
                Some("sess-a"),
                Ok(json!({
                    "action": "resume",
                    "at": 1000,
                    "resumed": false,
                    "alreadyCleared": false
                }))
            ),
            ResponseOutcome::Updated
        );
        assert_eq!(
            state.row_for(1, &key).and_then(|r| r.error.clone()),
            Some(RecoveryFeedback::NotResumed)
        );

        assert!(state.begin_request(1, key.clone(), RecoveryAction::Dismiss, 12));
        assert_eq!(
            state.apply_response(
                1,
                12,
                Some("sess-a"),
                Ok(json!({
                    "action": "dismiss",
                    "at": 1000,
                    "dismissed": false,
                    "alreadyCleared": true
                }))
            ),
            ResponseOutcome::ClearInterruption
        );
        assert!(state.row_for(1, &key).is_none());

        assert!(state.begin_request(1, key.clone(), RecoveryAction::Resume, 13));
        assert_eq!(
            state.apply_response(1, 13, Some("sess-a"), Err("conflict".into())),
            ResponseOutcome::Updated
        );
        assert_eq!(
            state.row_for(1, &key).and_then(|r| r.error.clone()),
            Some(RecoveryFeedback::Code("conflict".into()))
        );

        // Disconnect resets all state.
        state = State::default();
        assert!(state.row_for(1, &key).is_none());
    }

    #[test]
    fn mismatched_response_at_or_action_reports_error_instead_of_clearing() {
        let mut state = State::default();
        let key = sample_key("sess-a", 1000, InterruptionReason::Restart);

        assert!(state.begin_request(0, key.clone(), RecoveryAction::Resume, 21));
        assert_eq!(
            state.apply_response(
                0,
                21,
                Some("sess-a"),
                Ok(json!({
                    "action": "resume",
                    "at": 9999,
                    "resumed": true,
                    "alreadyCleared": false
                }))
            ),
            ResponseOutcome::Updated
        );
        assert_eq!(
            state.row_for(0, &key).and_then(|r| r.error.clone()),
            Some(RecoveryFeedback::Code("request_failed".into()))
        );
    }

    #[test]
    fn copy_and_error_labels_cover_both_languages() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };

        let update = Interruption {
            at: 1,
            reason: InterruptionReason::Update,
            waiting_for_user: false,
            waiting_background: false,
            from_version: Some("0.19.1".into()),
        };
        assert!(default_note(&update, true, en).contains("From v0.19.1"));
        assert!(default_note(&update, true, zh).contains("从 v0.19.1 更新"));
        assert!(default_note(&update, false, en).contains("Worktree is gone"));
        assert!(default_note(&update, false, zh).contains("工作树已移除"));
        assert!(!error_message(&RecoveryFeedback::NotResumed, en).is_empty());
        assert!(!error_message(&RecoveryFeedback::NotResumed, zh).is_empty());
        assert!(!error_message(&RecoveryFeedback::Code("conflict".into()), en).is_empty());
        assert!(!error_message(&RecoveryFeedback::Code("conflict".into()), zh).is_empty());
    }
}
