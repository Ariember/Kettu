//! Non-destructive returned-message preview and explicit confirm-remove UI for
//! GPUI `--live` mode (`sessions.previewReturned`, `sessions.dismissReturned`).
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

use gpui::{ClipboardItem, Context, Div, FontWeight, Role, Stateful, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Session, Workbench,
    host::live,
    ui::{Theme, col, icon, row},
};

const MAX_RETURNED_DRAFTS: usize = 8;
const MAX_SNIPPET_CHARS: usize = 220;
const NARROW_RETURNED_WIDTH: f32 = 460.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ReturnedScope {
    Session,
    Draft,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReturnedTarget {
    pub(super) scope: ReturnedScope,
    pub(super) session_key: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ReturnedDraftKind {
    Text,
    Unsupported,
    Sensitive,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReturnedDraftItem {
    pub(super) handle: String,
    pub(super) at: i64,
    pub(super) kind: ReturnedDraftKind,
    #[serde(default)]
    pub(super) text: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReturnedPreviewResponse {
    action: String,
    scope: ReturnedScope,
    revision: u64,
    #[serde(default = "default_supported")]
    supported: bool,
    #[serde(default)]
    drafts: Vec<ReturnedDraftItem>,
    #[serde(default)]
    more: bool,
}

fn default_supported() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReturnedDismissResponse {
    action: String,
    scope: ReturnedScope,
    handle: String,
    at: i64,
    #[serde(default)]
    dismissed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReturnedChangedEvent {
    event: String,
    scope: ReturnedScope,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LoadStatus {
    Loading { token: u32, automatic: bool },
    Ready,
    Inapplicable,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DismissRequest {
    target: ReturnedTarget,
    handle: String,
    at: i64,
    revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DismissPending {
    token: u32,
    handle: String,
    at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActionFeedback {
    ComposerNotEmpty,
    ExpiredOrStale,
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReturnedRowState {
    target: ReturnedTarget,
    status: LoadStatus,
    dirty: bool,
    revision: u64,
    drafts: Vec<ReturnedDraftItem>,
    more: bool,
    expanded: bool,
    placed_handles: BTreeSet<String>,
    confirming_dismiss: Option<String>,
    dismiss_pending: Option<DismissPending>,
    action_error: Option<ActionFeedback>,
}

impl ReturnedRowState {
    fn loading(target: ReturnedTarget, token: u32, automatic: bool) -> Self {
        Self {
            target,
            status: LoadStatus::Loading { token, automatic },
            dirty: false,
            revision: 0,
            drafts: Vec::new(),
            more: false,
            expanded: false,
            placed_handles: BTreeSet::new(),
            confirming_dismiss: None,
            dismiss_pending: None,
            action_error: None,
        }
    }

    fn mark_inapplicable(&mut self) {
        self.status = LoadStatus::Inapplicable;
        self.dirty = false;
        self.revision = 0;
        self.drafts.clear();
        self.more = false;
        self.expanded = false;
        self.placed_handles.clear();
        self.confirming_dismiss = None;
        self.dismiss_pending = None;
        self.action_error = None;
    }
}

#[derive(Default)]
pub(super) struct ReturnedState {
    rows: BTreeMap<usize, ReturnedRowState>,
    scheduled: RefCell<BTreeMap<usize, ReturnedTarget>>,
    host_unsupported: bool,
}

impl ReturnedState {
    fn row_for(&self, id: usize, target: &ReturnedTarget) -> Option<&ReturnedRowState> {
        self.rows.get(&id).filter(|row| row.target == *target)
    }

    fn needs_preview(&self, id: usize, target: &ReturnedTarget) -> bool {
        if self.host_unsupported {
            return false;
        }
        if self.scheduled.borrow().get(&id) == Some(target) {
            return false;
        }
        let Some(row) = self.rows.get(&id) else {
            return true;
        };
        if row.target != *target {
            return true;
        }
        match row.status {
            LoadStatus::Loading { .. } | LoadStatus::Inapplicable | LoadStatus::Error(_) => false,
            LoadStatus::Ready => row.dirty,
        }
    }

    fn mark_scheduled(&self, id: usize, target: ReturnedTarget) {
        self.scheduled.borrow_mut().insert(id, target);
    }

    fn clear_scheduled(&self, id: usize) {
        self.scheduled.borrow_mut().remove(&id);
    }

    pub(super) fn owns_token(&self, id: usize, token: u32) -> bool {
        if token == 0 {
            return false;
        }
        self.rows.get(&id).is_some_and(|row| {
            matches!(row.status, LoadStatus::Loading { token: pending, .. } if pending == token)
                || row
                    .dismiss_pending
                    .as_ref()
                    .is_some_and(|pending| pending.token == token)
        })
    }

    fn begin_preview(
        &mut self,
        id: usize,
        target: ReturnedTarget,
        token: u32,
        automatic: bool,
    ) -> bool {
        self.clear_scheduled(id);
        if token == 0 || self.host_unsupported {
            return false;
        }
        if let Some(existing) = self.rows.get_mut(&id)
            && existing.target == target
        {
            if matches!(existing.status, LoadStatus::Loading { .. }) {
                return false;
            }
            if automatic && matches!(existing.status, LoadStatus::Inapplicable) {
                return false;
            }
            existing.status = LoadStatus::Loading { token, automatic };
            existing.dirty = false;
            existing.confirming_dismiss = None;
            existing.action_error = None;
            return true;
        }
        self.rows
            .insert(id, ReturnedRowState::loading(target, token, automatic));
        true
    }

    fn record_preview_send_failure(&mut self, id: usize, target: ReturnedTarget, code: &str) {
        self.clear_scheduled(id);
        if let Some(existing) = self.rows.get_mut(&id)
            && existing.target == target
        {
            existing.status = LoadStatus::Error(code.to_owned());
            existing.dirty = false;
            return;
        }
        let mut state = ReturnedRowState::loading(target, 0, false);
        state.status = LoadStatus::Error(code.to_owned());
        self.rows.insert(id, state);
    }

    fn toggle_expanded(&mut self, id: usize, target: &ReturnedTarget) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target {
            return false;
        }
        row.expanded = !row.expanded;
        if !row.expanded {
            row.confirming_dismiss = None;
        }
        true
    }

    fn mark_placed(&mut self, id: usize, target: &ReturnedTarget, handle: &str) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target {
            return false;
        }
        row.placed_handles.insert(handle.to_owned());
        row.action_error = None;
        true
    }

    fn set_action_error(
        &mut self,
        id: usize,
        target: &ReturnedTarget,
        feedback: ActionFeedback,
    ) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target {
            return false;
        }
        row.action_error = Some(feedback);
        true
    }

    fn begin_confirm_dismiss(&mut self, id: usize, target: &ReturnedTarget, handle: &str) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target
            || row.dirty
            || row.dismiss_pending.is_some()
            || !row
                .drafts
                .iter()
                .any(|item| item.handle == handle && item.kind == ReturnedDraftKind::Text)
        {
            return false;
        }
        row.confirming_dismiss = Some(handle.to_owned());
        row.action_error = None;
        true
    }

    fn cancel_confirm_dismiss(&mut self, id: usize, target: &ReturnedTarget) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target || row.confirming_dismiss.is_none() {
            return false;
        }
        row.confirming_dismiss = None;
        true
    }

    fn begin_dismiss(
        &mut self,
        id: usize,
        target: &ReturnedTarget,
        handle: &str,
        at: i64,
        token: u32,
    ) -> bool {
        if token == 0 || self.host_unsupported {
            return false;
        }
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if row.target != *target || row.dirty || row.dismiss_pending.is_some() {
            return false;
        }
        row.confirming_dismiss = None;
        row.action_error = None;
        row.dismiss_pending = Some(DismissPending {
            token,
            handle: handle.to_owned(),
            at,
        });
        true
    }

    fn invalidate_from_event(
        &mut self,
        id: usize,
        current_target: Option<&ReturnedTarget>,
        event: Result<Value, String>,
    ) -> bool {
        let Ok(value) = event else {
            return false;
        };
        let Ok(parsed) = serde_json::from_value::<ReturnedChangedEvent>(value) else {
            return false;
        };
        if parsed.event != "returnedChanged" {
            return false;
        }
        let Some(target) = current_target else {
            return false;
        };
        if target.scope != parsed.scope {
            return false;
        }
        self.clear_scheduled(id);
        if let Some(row) = self.rows.get_mut(&id) {
            if row.target == *target {
                if matches!(row.status, LoadStatus::Inapplicable) {
                    return false;
                }
                row.dirty = true;
                row.confirming_dismiss = None;
                return true;
            }
            self.rows.remove(&id);
            return true;
        }
        true
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        current_target: Option<&ReturnedTarget>,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            return false;
        }
        let preview_automatic = self.rows.get(&id).and_then(|row| match row.status {
            LoadStatus::Loading {
                token: pending,
                automatic,
            } if pending == token => Some(automatic),
            _ => None,
        });
        let is_preview = preview_automatic.is_some();
        let is_dismiss = self.rows.get(&id).is_some_and(|row| {
            row.dismiss_pending
                .as_ref()
                .is_some_and(|pending| pending.token == token)
        });
        if !is_preview && !is_dismiss {
            return false;
        }

        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if current_target != Some(&row.target) {
            self.rows.remove(&id);
            self.clear_scheduled(id);
            return true;
        }

        if is_preview {
            match result {
                Ok(value) => match serde_json::from_value::<ReturnedPreviewResponse>(value) {
                    Ok(resp)
                        if resp.action == "returnedPreview" && resp.scope == row.target.scope =>
                    {
                        if !resp.supported {
                            self.host_unsupported = true;
                            self.rows.clear();
                            self.scheduled.borrow_mut().clear();
                            return true;
                        }
                        let mut drafts: Vec<ReturnedDraftItem> = resp
                            .drafts
                            .into_iter()
                            .filter(|item| !item.handle.is_empty() && item.at >= 0)
                            .take(MAX_RETURNED_DRAFTS)
                            .collect();
                        for item in &mut drafts {
                            if item.kind != ReturnedDraftKind::Text {
                                item.text = None;
                            }
                        }
                        let active_handles: BTreeSet<&str> =
                            drafts.iter().map(|item| item.handle.as_str()).collect();
                        row.placed_handles
                            .retain(|handle| active_handles.contains(handle.as_str()));
                        if row
                            .confirming_dismiss
                            .as_deref()
                            .is_some_and(|handle| !active_handles.contains(handle))
                        {
                            row.confirming_dismiss = None;
                        }
                        row.revision = resp.revision;
                        row.drafts = drafts;
                        row.more = resp.more;
                        row.status = LoadStatus::Ready;
                        if row.drafts.is_empty() {
                            row.expanded = false;
                            row.action_error = None;
                        }
                        return true;
                    }
                    _ => {
                        row.status = LoadStatus::Error("request_failed".into());
                        return true;
                    }
                },
                Err(code) => {
                    if preview_automatic == Some(true) && code == "operation_restricted" {
                        row.mark_inapplicable();
                        return true;
                    }
                    let code = if code.trim().is_empty() {
                        "request_failed".to_owned()
                    } else {
                        code
                    };
                    row.status = LoadStatus::Error(code);
                    return true;
                }
            }
        }

        let pending = row.dismiss_pending.take();
        let Some(pending) = pending else {
            return false;
        };
        match result {
            Ok(value) => match serde_json::from_value::<ReturnedDismissResponse>(value) {
                Ok(resp)
                    if resp.action == "returnedDismiss"
                        && resp.scope == row.target.scope
                        && resp.handle == pending.handle
                        && resp.at == pending.at =>
                {
                    if resp.dismissed {
                        row.drafts.retain(|item| item.handle != pending.handle);
                        row.placed_handles.remove(&pending.handle);
                        row.action_error = None;
                        if row.more {
                            row.dirty = true;
                        }
                        if row.drafts.is_empty() {
                            row.expanded = false;
                        }
                    } else {
                        row.dirty = true;
                        row.action_error = Some(ActionFeedback::ExpiredOrStale);
                    }
                    true
                }
                _ => {
                    row.action_error = Some(ActionFeedback::Code("request_failed".into()));
                    true
                }
            },
            Err(code) => {
                if code == "conflict" {
                    row.dirty = true;
                    row.action_error = Some(ActionFeedback::ExpiredOrStale);
                } else {
                    let code = if code.trim().is_empty() {
                        "request_failed".to_owned()
                    } else {
                        code
                    };
                    row.action_error = Some(ActionFeedback::Code(code));
                }
                true
            }
        }
    }
}

struct TargetEligibility<'a> {
    archived: bool,
    available: bool,
    changing: bool,
    parent_key: Option<&'a str>,
    is_draft: bool,
    current: bool,
    session_key: Option<&'a str>,
}

fn eligible_returned_target(info: TargetEligibility<'_>) -> Option<ReturnedTarget> {
    if info.archived || !info.available || info.changing || info.parent_key.is_some() {
        return None;
    }
    if info.is_draft {
        return Some(ReturnedTarget {
            scope: ReturnedScope::Draft,
            session_key: None,
        });
    }
    if !info.current {
        return None;
    }
    let key = info.session_key?;
    Some(ReturnedTarget {
        scope: ReturnedScope::Session,
        session_key: Some(key.to_owned()),
    })
}

pub(super) fn returned_target(session: &Session) -> Option<ReturnedTarget> {
    eligible_returned_target(TargetEligibility {
        archived: session.archived,
        available: session.session_available(),
        changing: session.live.changing(),
        parent_key: session.live.parent_key(),
        is_draft: session.is_draft(),
        current: session.live.current(),
        session_key: session.live.session_key(),
    })
}

fn preview_snippet(text: &str) -> String {
    let mut normalized = String::new();
    let mut count = 0usize;
    let mut prev_space = false;
    for ch in text.trim().chars() {
        let mapped = if ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= MAX_SNIPPET_CHARS {
            normalized.push('…');
            return normalized;
        }
        normalized.push(mapped);
        count += 1;
    }
    normalized
}

fn feedback_label(feedback: &ActionFeedback, t: Theme) -> &'static str {
    match feedback {
        ActionFeedback::ComposerNotEmpty => t.tr(
            "Composer is not empty. Clear it first or copy the text.",
            "输入框非空，请先清空草稿或直接复制纯文本。",
        ),
        ActionFeedback::ExpiredOrStale => t.tr(
            "This returned message expired or changed on the host. Refresh to view the latest list.",
            "该退回消息已过期或状态已变化，请刷新查看最新列表。",
        ),
        ActionFeedback::Code(code) => match code.as_str() {
            "conflict" => t.tr(
                "Returned message list changed. Refresh before removing.",
                "退回消息列表已更新，请先刷新后再移除。",
            ),
            "operation_restricted" => t.tr(
                "Only restorable plain-text messages can be removed here.",
                "仅支持移除可还原的纯文本退回消息。",
            ),
            "disconnected" => t.tr(
                "Local services are disconnected. Reconnect before retrying.",
                "本机服务已断开，请重新连接后再试。",
            ),
            other => live::label(other, t),
        },
    }
}

impl Workbench {
    pub(super) fn schedule_returned_preview(&self, index: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || index != self.active || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some(target) = returned_target(session) else {
            return;
        };
        if !self.live_recovery.returned.needs_preview(index, &target) {
            return;
        }
        self.live_recovery
            .returned
            .mark_scheduled(index, target.clone());
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                this.live_recovery.returned.clear_scheduled(index);
                if this.active == index {
                    this.ensure_returned_preview(index, false, cx);
                }
            });
        });
    }

    pub(crate) fn ensure_returned_preview(
        &mut self,
        index: usize,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.live_recovery.returned.host_unsupported {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some(target) = returned_target(session) else {
            return;
        };
        if !force && !self.live_recovery.returned.needs_preview(index, &target) {
            return;
        }
        if !self.services_ready() {
            if force {
                self.live_recovery.returned.record_preview_send_failure(
                    index,
                    target,
                    "disconnected",
                );
                cx.notify();
            }
            return;
        }
        let payload = json!({
            "action": "returnedPreview",
            "scope": target.scope,
        });
        let Some(token) = self.send_service("recovery", index, payload, cx) else {
            if force {
                self.live_recovery.returned.record_preview_send_failure(
                    index,
                    target,
                    "disconnected",
                );
                cx.notify();
            }
            return;
        };
        if self
            .live_recovery
            .returned
            .begin_preview(index, target, token, !force)
        {
            cx.notify();
        }
    }

    fn place_returned_text(
        &mut self,
        index: usize,
        expected: ReturnedTarget,
        handle: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || index != self.active {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some(current) = returned_target(session) else {
            return;
        };
        if current != expected {
            return;
        }
        let text = self
            .live_recovery
            .returned
            .row_for(index, &current)
            .and_then(|row| {
                row.drafts
                    .iter()
                    .find(|item| item.handle == handle && item.kind == ReturnedDraftKind::Text)
            })
            .and_then(|item| item.text.clone());
        let Some(text) = text else {
            return;
        };

        let empty_composer = !self.composer.is_composing(cx)
            && self.composer.value(cx).trim().is_empty()
            && !self.composer.has_active_text_draft(cx)
            && !self.composer.has_session_draft(self.active, index)
            && !self.composer.has_pending_input(cx);
        if !empty_composer {
            self.live_recovery.returned.set_action_error(
                index,
                &current,
                ActionFeedback::ComposerNotEmpty,
            );
            self.notice(
                feedback_label(&ActionFeedback::ComposerNotEmpty, self.theme),
                cx,
            );
            cx.notify();
            return;
        }

        self.composer.set_value(text, window, cx);
        self.composer.focus(window, cx);
        self.live_recovery
            .returned
            .mark_placed(index, &current, &handle);
        self.notice(
            self.theme.tr(
                "Placed in composer (not sent). Host copy stays until you remove it.",
                "已放入输入框（未自动发送），主机副本保留至你确认移除。",
            ),
            cx,
        );
        cx.notify();
    }

    fn copy_returned_text(
        &mut self,
        index: usize,
        expected: ReturnedTarget,
        handle: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || index != self.active {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some(current) = returned_target(session) else {
            return;
        };
        if current != expected {
            return;
        }
        let text = self
            .live_recovery
            .returned
            .row_for(index, &current)
            .and_then(|row| {
                row.drafts
                    .iter()
                    .find(|item| item.handle == handle && item.kind == ReturnedDraftKind::Text)
            })
            .and_then(|item| item.text.clone());
        let Some(text) = text else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notice(
            self.theme.tr(
                "Copied returned message. Host copy is unchanged.",
                "已复制退回的消息，主机副本未移除。",
            ),
            cx,
        );
        cx.notify();
    }

    fn submit_returned_dismiss(
        &mut self,
        index: usize,
        request: DismissRequest,
        confirmed: bool,
        cx: &mut Context<Self>,
    ) {
        if !confirmed || self.live.is_none() || self.live_recovery.returned.host_unsupported {
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        let Some(current) = returned_target(session) else {
            return;
        };
        if current != request.target {
            return;
        }
        let valid_item = self
            .live_recovery
            .returned
            .row_for(index, &current)
            .is_some_and(|row| {
                !row.dirty
                    && row.revision == request.revision
                    && row.dismiss_pending.is_none()
                    && row.drafts.iter().any(|item| {
                        item.handle == request.handle
                            && item.at == request.at
                            && item.kind == ReturnedDraftKind::Text
                    })
            });
        if !valid_item {
            self.live_recovery.returned.set_action_error(
                index,
                &current,
                ActionFeedback::ExpiredOrStale,
            );
            cx.notify();
            return;
        }
        if !self.services_ready() {
            self.live_recovery.returned.set_action_error(
                index,
                &current,
                ActionFeedback::Code("disconnected".into()),
            );
            cx.notify();
            return;
        }

        let payload = json!({
            "action": "returnedDismiss",
            "scope": current.scope,
            "handle": request.handle,
            "at": request.at,
            "revision": request.revision,
            "confirmed": true,
        });
        let Some(token) = self.send_service("recovery", index, payload, cx) else {
            self.live_recovery.returned.set_action_error(
                index,
                &current,
                ActionFeedback::Code("disconnected".into()),
            );
            cx.notify();
            return;
        };
        if self.live_recovery.returned.begin_dismiss(
            index,
            &current,
            &request.handle,
            request.at,
            token,
        ) {
            cx.notify();
        }
    }

    pub(super) fn receive_returned_event(
        &mut self,
        id: usize,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let current = self.sessions.get(id).and_then(returned_target);
        if self
            .live_recovery
            .returned
            .invalidate_from_event(id, current.as_ref(), result)
        {
            if id == self.active && self.services_ready() {
                self.ensure_returned_preview(id, false, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn receive_returned_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let current = self.sessions.get(id).and_then(returned_target);
        if self
            .live_recovery
            .returned
            .apply_response(id, token, current.as_ref(), result)
        {
            if id == self.active
                && self.services_ready()
                && current
                    .as_ref()
                    .is_some_and(|t| self.live_recovery.returned.needs_preview(id, t))
            {
                self.ensure_returned_preview(id, false, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn returned_tray_card(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.live.as_ref()?;
        if self.live_recovery.returned.host_unsupported {
            return None;
        }
        let session = self.sessions.get(index)?;
        let target = returned_target(session)?;
        let state = self.live_recovery.returned.row_for(index, &target)?;
        if matches!(state.status, LoadStatus::Inapplicable) {
            return None;
        }

        let t = self.theme;
        let focused = index == self.active;
        let ready = self.services_ready();
        let loading = matches!(state.status, LoadStatus::Loading { .. });
        let load_error = match &state.status {
            LoadStatus::Error(code) => Some(code.as_str()),
            _ => None,
        };
        if state.drafts.is_empty() && load_error.is_none() {
            return None;
        }

        let count = state.drafts.len();
        let has_unsupported = state
            .drafts
            .iter()
            .any(|item| item.kind == ReturnedDraftKind::Unsupported);
        let has_sensitive = state
            .drafts
            .iter()
            .any(|item| item.kind == ReturnedDraftKind::Sensitive);
        let dismiss_busy = state.dismiss_pending.is_some();
        let interactive = focused && ready && !dismiss_busy;
        let narrow = width < NARROW_RETURNED_WIDTH;

        let header_title = if count == 0 {
            t.tr("Returned messages", "退回的消息").to_owned()
        } else if state.more {
            if t.zh {
                format!("退回的消息（{count}+ 条）")
            } else {
                format!("Returned messages ({count}+)")
            }
        } else if t.zh {
            format!("退回的消息（{count} 条）")
        } else if count == 1 {
            "Returned message (1)".to_owned()
        } else {
            format!("Returned messages ({count})")
        };

        let header_sub = if let Some(code) = load_error {
            live::label(code, t).to_owned()
        } else if target.scope == ReturnedScope::Draft {
            t.tr(
                "New session · original project unknown · host copy kept",
                "新建草稿 · 原项目未知 · 主机副本保留",
            )
            .to_owned()
        } else if has_unsupported || has_sensitive {
            t.tr(
                "Read-only · attachments, media, or sensitive items stay on host",
                "只读预览 · 附件、媒体或敏感内容仅保留在主机中",
            )
            .to_owned()
        } else if state.more || count > 1 {
            t.tr(
                "Read-only · review before placing into an empty composer",
                "只读预览 · 核对后再放入空输入框，不会自动发送",
            )
            .to_owned()
        } else {
            t.tr(
                "Read-only · copy or place into an empty composer",
                "只读预览 · 可复制或放回空输入框",
            )
            .to_owned()
        };

        let small_ghost = |id: (&'static str, usize), label: &'static str, enabled: bool| {
            row()
                .id(id)
                .h(px(22.))
                .px(px(7.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .text_size(px(11.5))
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

        let refresh_enabled = focused && ready && !loading && !dismiss_busy;
        let refresh_label = if loading {
            t.tr("Refreshing…", "刷新中…")
        } else if load_error.is_some() {
            t.tr("Retry", "重试")
        } else {
            t.tr("Refresh", "刷新")
        };
        let toggle_label = if state.expanded {
            t.tr("Hide", "收起")
        } else {
            t.tr("Show", "展开")
        };
        let toggle_target = target.clone();

        let header_controls = row()
            .gap(px(4.))
            .flex_shrink_0()
            .child(
                small_ghost(("returned-refresh", index), refresh_label, refresh_enabled)
                    .child(icon("RefreshIcon", 12., t.c("composer-muted")))
                    .when(refresh_enabled, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.ensure_returned_preview(index, true, cx);
                        }))
                    }),
            )
            .when(count > 0, |r| {
                let toggle_enabled = focused;
                r.child(
                    small_ghost(("returned-toggle", index), toggle_label, toggle_enabled)
                        .child(icon(
                            if state.expanded {
                                "ArrowUp01Icon"
                            } else {
                                "ArrowDown01Icon"
                            },
                            12.,
                            t.c("composer-muted"),
                        ))
                        .when(toggle_enabled, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                if this
                                    .live_recovery
                                    .returned
                                    .toggle_expanded(index, &toggle_target)
                                {
                                    cx.notify();
                                }
                            }))
                        }),
                )
            });

        let header_info = row()
            .flex_1()
            .min_w_0()
            .items_start()
            .gap(px(7.))
            .child(div().pt(px(2.)).flex_shrink_0().child(icon(
                "ArrowTurnBackwardIcon",
                14.,
                if load_error.is_some() {
                    t.c("danger")
                } else {
                    t.c("tone-amber")
                },
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("composer-ink"))
                            .child(header_title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(if load_error.is_some() {
                                t.c("danger")
                            } else {
                                t.c("composer-muted")
                            })
                            .child(header_sub),
                    ),
            );

        let mut card = col()
            .id(("returned-drafts-tray", index))
            .min_w_0()
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .gap(px(6.))
            .rounded(px(10.))
            .bg(t.c("composer-bg"))
            .border_1()
            .border_color(if load_error.is_some() {
                t.c("danger").opacity(0.45)
            } else {
                t.c("composer-line-strong")
            })
            .child(if narrow {
                col()
                    .min_w_0()
                    .w_full()
                    .gap(px(6.))
                    .child(header_info)
                    .child(row().w_full().justify_end().child(header_controls))
            } else {
                row()
                    .min_w_0()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(header_info)
                    .child(header_controls)
            });

        if state.expanded && count > 0 {
            if let Some(feedback) = &state.action_error {
                card = card.child(
                    div()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .text_color(t.c("danger"))
                        .child(feedback_label(feedback, t)),
                );
            }

            let composer_empty = focused
                && !self.composer.is_composing(cx)
                && self.composer.value(cx).trim().is_empty()
                && !self.composer.has_active_text_draft(cx)
                && !self.composer.has_session_draft(self.active, index)
                && !self.composer.has_pending_input(cx);

            let mut list = col()
                .id(("returned-drafts-list", index))
                .min_w_0()
                .w_full()
                .max_h(px(184.))
                .overflow_y_scroll()
                .gap(px(5.));

            for (item_ix, item) in state.drafts.iter().enumerate() {
                let row_id = index.saturating_mul(16).saturating_add(item_ix);
                let confirming = state.confirming_dismiss.as_deref() == Some(item.handle.as_str());
                let removing = state
                    .dismiss_pending
                    .as_ref()
                    .is_some_and(|pending| pending.handle == item.handle);
                let placed = state.placed_handles.contains(&item.handle);

                let item_card = match item.kind {
                    ReturnedDraftKind::Text => {
                        let snippet = item.text.as_deref().map(preview_snippet).unwrap_or_default();
                        let status_line = if confirming {
                            Some(t.tr(
                                "Remove this host copy permanently? Your composer draft is unchanged.",
                                "确认永久移除主机中的这条退回副本？不会影响输入框中的内容。",
                            ))
                        } else if placed {
                            Some(t.tr(
                                "Placed in composer · host copy kept until you remove it",
                                "已放入输入框 · 主机副本仍保留，确认后再移除",
                            ))
                        } else if !composer_empty {
                            Some(t.tr(
                                "Composer has content · copy text or clear composer to place",
                                "输入框已有内容 · 可直接复制，或清空输入框后再放回",
                            ))
                        } else {
                            None
                        };

                        let item_actions = if confirming {
                            let cancel_target = target.clone();
                            let confirm_target = target.clone();
                            let confirm_handle = item.handle.clone();
                            let confirm_at = item.at;
                            let confirm_rev = state.revision;
                            row()
                                .gap(px(5.))
                                .flex_shrink_0()
                                .child(
                                    small_ghost(
                                        ("returned-dismiss-cancel", row_id),
                                        t.tr("Cancel", "取消"),
                                        interactive,
                                    )
                                    .when(interactive, |d| {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            if this
                                                .live_recovery
                                                .returned
                                                .cancel_confirm_dismiss(index, &cancel_target)
                                            {
                                                cx.notify();
                                            }
                                        }))
                                    }),
                                )
                                .child(
                                    row()
                                        .id(("returned-dismiss-confirm", row_id))
                                        .h(px(22.))
                                        .px(px(8.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .flex_shrink_0()
                                        .bg(t.c("tray-warn-bg"))
                                        .border_1()
                                        .border_color(t.c("tone-amber-edge"))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("tray-warn-ink"))
                                        .when(interactive, |d| {
                                            let label = t.tr("Confirm remove", "确认移除");
                                            d.role(Role::Button)
                                                .aria_label(label)
                                                .tab_stop(true)
                                                .focusable()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(t.c("tray-warn-hover")))
                                                .focus_visible(|s| {
                                                    s.border_1()
                                                        .border_color(t.c("focus-ring-color"))
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.submit_returned_dismiss(
                                                        index,
                                                        DismissRequest {
                                                            target: confirm_target.clone(),
                                                            handle: confirm_handle.clone(),
                                                            at: confirm_at,
                                                            revision: confirm_rev,
                                                        },
                                                        true,
                                                        cx,
                                                    );
                                                }))
                                        })
                                        .child(t.tr("Confirm remove", "确认移除")),
                                )
                        } else {
                            let place_target = target.clone();
                            let place_handle = item.handle.clone();
                            let copy_target = target.clone();
                            let copy_handle = item.handle.clone();
                            let dismiss_target = target.clone();
                            let dismiss_handle = item.handle.clone();
                            let can_place = focused && !removing && composer_empty;
                            let can_copy = focused && !removing;
                            let can_dismiss = interactive && !state.dirty;
                            row()
                                .gap(px(4.))
                                .flex_shrink_0()
                                .child(
                                    small_ghost(
                                        ("returned-place", row_id),
                                        t.tr("Place", "放回输入框"),
                                        can_place,
                                    )
                                    .when(can_place, |d| {
                                        d.on_click(cx.listener(move |this, _, window, cx| {
                                            this.place_returned_text(
                                                index,
                                                place_target.clone(),
                                                place_handle.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                    }),
                                )
                                .child(
                                    small_ghost(
                                        ("returned-copy", row_id),
                                        t.tr("Copy", "复制"),
                                        can_copy,
                                    )
                                    .child(icon("Copy01Icon", 11.5, t.c("composer-muted")))
                                    .when(can_copy, |d| {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_returned_text(
                                                index,
                                                copy_target.clone(),
                                                copy_handle.clone(),
                                                cx,
                                            );
                                        }))
                                    }),
                                )
                                .child(
                                    small_ghost(
                                        ("returned-remove", row_id),
                                        if removing {
                                            t.tr("Removing…", "移除中…")
                                        } else {
                                            t.tr("Remove", "移除")
                                        },
                                        can_dismiss,
                                    )
                                    .child(icon("Delete02Icon", 11.5, t.c("composer-muted")))
                                    .when(can_dismiss, |d| {
                                        d.on_click(cx.listener(move |this, _, _, cx| {
                                            if this.live_recovery.returned.begin_confirm_dismiss(
                                                index,
                                                &dismiss_target,
                                                &dismiss_handle,
                                            ) {
                                                cx.notify();
                                            }
                                        }))
                                    }),
                                )
                        };

                        let body = col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .line_height(px(16.5))
                                    .text_color(t.c("composer-ink"))
                                    .child(snippet),
                            )
                            .when_some(status_line, |d, note| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(11.))
                                        .line_height(px(14.5))
                                        .text_color(if confirming {
                                            t.c("tone-amber")
                                        } else {
                                            t.c("composer-muted")
                                        })
                                        .child(note),
                                )
                            });

                        col()
                            .min_w_0()
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .bg(t.c("tone-amber-fill"))
                            .border_1()
                            .border_color(t.c("composer-line-strong"))
                            .child(if narrow {
                                col()
                                    .min_w_0()
                                    .w_full()
                                    .gap(px(6.))
                                    .child(body)
                                    .child(row().w_full().justify_end().child(item_actions))
                            } else {
                                row()
                                    .min_w_0()
                                    .w_full()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(body)
                                    .child(item_actions)
                            })
                    }
                    ReturnedDraftKind::Unsupported => {
                        let take_id = match target.scope {
                            ReturnedScope::Session => Some(index),
                            ReturnedScope::Draft => None,
                        };
                        let can_take = interactive && !removing;
                        row()
                            .min_w_0()
                            .w_full()
                            .items_center()
                            .gap(px(7.))
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.c("composer-line-strong"))
                            .child(div().pt(px(1.)).flex_shrink_0().child(icon(
                                "AlertCircleIcon",
                                13.5,
                                t.c("composer-muted"),
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .line_height(px(15.5))
                                    .text_color(t.c("composer-muted"))
                                    .child(t.tr(
                                        "Contains attachments or media kept safely on host.",
                                        "包含附件或媒体，已安全保留在主机中。",
                                    )),
                            )
                            .child(
                                small_ghost(
                                    ("returned-take-attachments", row_id),
                                    t.tr("Restore with attachments", "恢复含附件草稿"),
                                    can_take,
                                )
                                .when(can_take, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| {
                                        this.take_returned_messages(take_id, cx);
                                    }))
                                }),
                            )
                    }
                    ReturnedDraftKind::Sensitive => row()
                        .min_w_0()
                        .w_full()
                        .items_start()
                        .gap(px(7.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.c("tone-amber-edge"))
                        .bg(t.c("tone-amber-fill"))
                        .child(div().pt(px(1.)).flex_shrink_0().child(icon(
                            "Alert02Icon",
                            13.5,
                            t.c("tone-amber"),
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .line_height(px(15.5))
                                .text_color(t.c("composer-muted"))
                                .child(t.tr(
                                    "Sensitive content hidden. Kept on host without display or removal.",
                                    "包含敏感内容，已隐藏且保留在主机中，不在此展示或移除。",
                                )),
                        ),
                };

                list = list.child(item_card);
            }

            card = card.child(list);

            if state.more {
                card = card.child(
                    div()
                        .min_w_0()
                        .text_size(px(11.))
                        .line_height(px(15.))
                        .text_color(t.c("composer-muted"))
                        .child(t.tr(
                            "Showing up to 8 returned messages. Additional messages remain safely on the host.",
                            "当前最多展示 8 条退回消息，其余条目仍安全保留在主机中。",
                        )),
                );
            }
        }

        Some(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_target(key: &str) -> ReturnedTarget {
        ReturnedTarget {
            scope: ReturnedScope::Session,
            session_key: Some(key.to_owned()),
        }
    }

    fn draft_target() -> ReturnedTarget {
        ReturnedTarget {
            scope: ReturnedScope::Draft,
            session_key: None,
        }
    }

    #[test]
    fn preview_state_prevents_per_frame_loops_and_handles_old_hosts() {
        let mut state = ReturnedState::default();
        let target = session_target("sess-1");

        assert!(state.needs_preview(0, &target));
        state.mark_scheduled(0, target.clone());
        // Already scheduled for this target -> will not re-defer on next frame.
        assert!(!state.needs_preview(0, &target));

        assert!(state.begin_preview(0, target.clone(), 10, true));
        assert!(state.owns_token(0, 10));
        assert!(!state.needs_preview(0, &target));

        // Real error stops automatic refetch loop until manual retry or push event.
        assert!(state.apply_response(0, 10, Some(&target), Err("request_failed".into())));
        assert_eq!(
            state.row_for(0, &target).map(|r| &r.status),
            Some(&LoadStatus::Error("request_failed".into()))
        );
        assert!(!state.needs_preview(0, &target));

        // Unsupported old host flips host_unsupported and never retries automatically.
        assert!(state.begin_preview(0, target.clone(), 11, false));
        assert!(state.apply_response(
            0,
            11,
            Some(&target),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 1,
                "supported": false,
                "drafts": [],
                "more": false
            }))
        ));
        assert!(state.host_unsupported);
        assert!(!state.needs_preview(0, &target));
        assert!(!state.needs_preview(1, &draft_target()));
    }

    #[test]
    fn child_session_with_parent_key_is_skipped_by_target_guard() {
        assert_eq!(
            eligible_returned_target(TargetEligibility {
                archived: false,
                available: true,
                changing: false,
                parent_key: Some("parent-session"),
                is_draft: false,
                current: true,
                session_key: Some("child-session"),
            }),
            None
        );
        assert_eq!(
            eligible_returned_target(TargetEligibility {
                archived: false,
                available: true,
                changing: false,
                parent_key: None,
                is_draft: false,
                current: true,
                session_key: Some("user-session"),
            }),
            Some(session_target("user-session"))
        );
        assert_eq!(
            eligible_returned_target(TargetEligibility {
                archived: false,
                available: true,
                changing: false,
                parent_key: None,
                is_draft: true,
                current: false,
                session_key: None,
            }),
            Some(draft_target())
        );
    }

    #[test]
    fn automatic_preview_operation_restricted_marks_only_current_target_inapplicable() {
        let mut state = ReturnedState::default();
        let target_restricted = session_target("sess-routine");
        let target_other_row = session_target("sess-user-1");
        let target_switched = session_target("sess-user-2");

        // Pre-populate cached text to verify inapplicable transition clears prior cache.
        assert!(state.begin_preview(0, target_restricted.clone(), 30, true));
        assert!(state.apply_response(
            0,
            30,
            Some(&target_restricted),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 2,
                "supported": true,
                "drafts": [
                    { "handle": "rd_1", "at": 1000, "kind": "text", "text": "cached draft" }
                ],
                "more": true
            }))
        ));
        assert!(state.mark_placed(0, &target_restricted, "rd_1"));
        assert!(state.toggle_expanded(0, &target_restricted));
        assert!(state.invalidate_from_event(
            0,
            Some(&target_restricted),
            Ok(json!({ "event": "returnedChanged", "scope": "session" }))
        ));

        // Automatic preview rejected with operation_restricted -> per-target Inapplicable.
        assert!(state.begin_preview(0, target_restricted.clone(), 31, true));
        assert!(state.apply_response(
            0,
            31,
            Some(&target_restricted),
            Err("operation_restricted".into())
        ));
        assert!(!state.host_unsupported);

        let row = state
            .row_for(0, &target_restricted)
            .expect("row tracks inapplicable target");
        assert_eq!(row.status, LoadStatus::Inapplicable);
        assert!(row.drafts.is_empty());
        assert!(row.placed_handles.is_empty());
        assert_eq!(row.revision, 0);
        assert!(!row.more);
        assert!(!row.expanded);
        assert!(!row.dirty);
        assert!(row.action_error.is_none());

        // Same target never loops automatically, even if a push event arrives.
        assert!(!state.needs_preview(0, &target_restricted));
        assert!(!state.begin_preview(0, target_restricted.clone(), 32, true));
        assert!(!state.invalidate_from_event(
            0,
            Some(&target_restricted),
            Ok(json!({ "event": "returnedChanged", "scope": "session" }))
        ));
        assert!(!state.needs_preview(0, &target_restricted));

        // Switching the same row to another session or checking other rows stays unaffected.
        assert!(state.needs_preview(0, &target_switched));
        assert!(state.needs_preview(1, &target_other_row));
        assert!(state.needs_preview(2, &draft_target()));
        assert!(state.begin_preview(0, target_switched.clone(), 33, true));
        assert!(state.apply_response(
            0,
            33,
            Some(&target_switched),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 3,
                "supported": true,
                "drafts": [
                    { "handle": "rd_2", "at": 2000, "kind": "text", "text": "still works" }
                ],
                "more": false
            }))
        ));
        assert_eq!(
            state.row_for(0, &target_switched).map(|r| &r.status),
            Some(&LoadStatus::Ready)
        );
    }

    #[test]
    fn real_preview_failures_and_explicit_dismiss_errors_remain_visible() {
        let mut state = ReturnedState::default();
        let target = session_target("sess-user");

        // Automatic preview with unexpected error stays visible Error (never Inapplicable).
        assert!(state.begin_preview(0, target.clone(), 40, true));
        assert!(state.apply_response(0, 40, Some(&target), Err("session_busy".into())));
        assert_eq!(
            state.row_for(0, &target).map(|r| &r.status),
            Some(&LoadStatus::Error("session_busy".into()))
        );
        assert!(!state.needs_preview(0, &target));

        // Manual refresh returning operation_restricted stays visible Error.
        assert!(state.begin_preview(0, target.clone(), 41, false));
        assert!(state.apply_response(0, 41, Some(&target), Err("operation_restricted".into())));
        assert_eq!(
            state.row_for(0, &target).map(|r| &r.status),
            Some(&LoadStatus::Error("operation_restricted".into()))
        );

        // Explicit dismiss returning operation_restricted never hides the row as Inapplicable.
        assert!(state.begin_preview(0, target.clone(), 42, false));
        assert!(state.apply_response(
            0,
            42,
            Some(&target),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 7,
                "supported": true,
                "drafts": [
                    { "handle": "rd_5", "at": 3000, "kind": "text", "text": "keep visible" }
                ],
                "more": false
            }))
        ));
        assert!(state.begin_dismiss(0, &target, "rd_5", 3000, 43));
        assert!(state.apply_response(0, 43, Some(&target), Err("operation_restricted".into())));
        let row = state.row_for(0, &target).expect("row remains ready");
        assert_eq!(row.status, LoadStatus::Ready);
        assert_eq!(row.drafts.len(), 1);
        assert_eq!(
            row.action_error,
            Some(ActionFeedback::Code("operation_restricted".into()))
        );
    }

    #[test]
    fn dismiss_guards_non_text_stale_revision_and_target_switches() {
        let mut state = ReturnedState::default();
        let target_a = session_target("sess-a");
        let target_b = session_target("sess-b");

        assert!(state.begin_preview(0, target_a.clone(), 20, true));
        assert!(state.apply_response(
            0,
            20,
            Some(&target_a),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 4,
                "supported": true,
                "drafts": [
                    { "handle": "rd_1", "at": 1000, "kind": "text", "text": "/review src/main.rs" },
                    { "handle": "rd_2", "at": 1001, "kind": "unsupported", "text": "should strip" },
                    { "handle": "rd_3", "at": 1002, "kind": "sensitive", "text": "sk-secret" }
                ],
                "more": true
            }))
        ));

        let row = state.row_for(0, &target_a).expect("row ready");
        assert_eq!(row.drafts.len(), 3);
        assert_eq!(row.drafts[0].text.as_deref(), Some("/review src/main.rs"));
        assert_eq!(row.drafts[1].text, None);
        assert_eq!(row.drafts[2].text, None);

        // Non-text items cannot enter confirm-dismiss.
        assert!(!state.begin_confirm_dismiss(0, &target_a, "rd_2"));
        assert!(!state.begin_confirm_dismiss(0, &target_a, "rd_3"));
        assert!(state.begin_confirm_dismiss(0, &target_a, "rd_1"));

        // Event invalidation marks dirty and clears pending confirm without deleting list.
        assert!(state.invalidate_from_event(
            0,
            Some(&target_a),
            Ok(json!({ "event": "returnedChanged", "scope": "session" }))
        ));
        assert!(state.needs_preview(0, &target_a));
        assert!(!state.begin_dismiss(0, &target_a, "rd_1", 1000, 21));

        // Fresh preview clears dirty; dismiss succeeds and marks dirty again because more=true.
        assert!(state.begin_preview(0, target_a.clone(), 22, true));
        assert!(state.apply_response(
            0,
            22,
            Some(&target_a),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 5,
                "supported": true,
                "drafts": [
                    { "handle": "rd_1", "at": 1000, "kind": "text", "text": "/review src/main.rs" }
                ],
                "more": true
            }))
        ));
        assert!(state.mark_placed(0, &target_a, "rd_1"));
        assert!(state.begin_dismiss(0, &target_a, "rd_1", 1000, 23));
        assert!(state.apply_response(
            0,
            23,
            Some(&target_a),
            Ok(json!({
                "action": "returnedDismiss",
                "scope": "session",
                "handle": "rd_1",
                "at": 1000,
                "dismissed": true
            }))
        ));
        let updated = state.row_for(0, &target_a).expect("row still tracked");
        assert!(updated.drafts.is_empty());
        assert!(updated.dirty);

        // Switching row target ignores stale response for previous session.
        assert!(state.begin_preview(0, target_a.clone(), 24, true));
        assert!(state.apply_response(
            0,
            24,
            Some(&target_b),
            Ok(json!({
                "action": "returnedPreview",
                "scope": "session",
                "revision": 6,
                "supported": true,
                "drafts": [{ "handle": "rd_9", "at": 2000, "kind": "text", "text": "old" }],
                "more": false
            }))
        ));
        assert!(state.row_for(0, &target_b).is_none());
    }

    #[test]
    fn snippet_collapses_whitespace_and_truncates_long_text() {
        assert_eq!(preview_snippet("  /plan\n\tstep 1  "), "/plan step 1");
        let long = "a".repeat(MAX_SNIPPET_CHARS + 20);
        let snippet = preview_snippet(&long);
        assert!(snippet.ends_with('…'));
        assert_eq!(snippet.chars().count(), MAX_SNIPPET_CHARS + 1);
    }
}
