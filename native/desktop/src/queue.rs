//! The host owns the queue in both hosted modes. Keep unacknowledged input
//! separately so a rejected operation can be returned to the correct draft.
mod stack;
pub(crate) use stack::Fan;

use crate::{
    Workbench,
    composer::Submission,
    host::Request,
    queueundo_live::{ImmediateMode, QueueSendAction},
    ui::{col, icon, row},
};
use gpui::{Context, Div, FontWeight, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub(crate) struct Item {
    pub entry: String,
    pub text: String,
    #[serde(default)]
    pub editable: bool,
}

#[derive(Default)]
pub(crate) struct Queue {
    pub items: Vec<Item>,
    pub paused: bool,
    pub pending: BTreeMap<u32, Submission>,
    pub editing: HashMap<String, Submission>,
    // The queue's text projection includes file names. Only an acknowledged
    // entry id can recover the original editable draft and its selections.
    confirmed: HashMap<String, Submission>,
    expanded: bool,
    confirm_remove_all: bool,
}

impl Queue {
    pub fn has_messages(&self) -> bool {
        !self.items.is_empty() || !self.pending.is_empty() || !self.editing.is_empty()
    }

    pub(crate) fn accept(&mut self, token: u32, entry: Option<String>) {
        if let Some(message) = self.pending.remove(&token)
            && let Some(entry) = entry
        {
            self.confirmed.insert(entry, message);
        }
    }

    pub(crate) fn interrupted(&mut self) -> Vec<Submission> {
        std::mem::take(&mut self.pending)
            .into_values()
            .chain(std::mem::take(&mut self.editing).into_values())
            .collect()
    }

    pub fn replace(&mut self, items: Vec<Item>, paused: bool) {
        if self.items != items {
            // Don't apply a stale confirmation to messages that arrived since the click.
            self.confirm_remove_all = false;
            if !self.confirmed.is_empty() {
                let entries: HashSet<_> = items.iter().map(|item| item.entry.as_str()).collect();
                self.confirmed.retain(|id, _| entries.contains(id.as_str()));
            }
        }
        self.items = items;
        self.paused = paused;
        self.collapse_if_short();
    }
    pub fn pause(&mut self) {
        self.paused = !self.items.is_empty();
    }
    fn collapse_if_short(&mut self) {
        if self.items.len() < 2 {
            self.expanded = false;
        }
        if self.items.is_empty() {
            self.paused = false;
        }
    }
    fn take(&mut self, entry: &str) -> Option<String> {
        let index = self.items.iter().position(|it| it.entry == entry)?;
        self.confirm_remove_all = false;
        let item = self.items.remove(index);
        self.collapse_if_short();
        Some(item.text)
    }
    fn next(&mut self) -> Option<String> {
        if self.paused || self.items.is_empty() {
            return None;
        }
        self.confirm_remove_all = false;
        let item = self.items.remove(0);
        self.collapse_if_short();
        Some(item.text)
    }
}

impl Workbench {
    pub(crate) fn enqueue(
        &mut self,
        message: Submission,
        now: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let id = self.active;
        let token = self.next_queue_token;
        self.next_queue_token = token.wrapping_add(1);
        if self.host.is_some() {
            if !self.send_host(
                Request::Queue {
                    text: message.clone(),
                    now,
                    token,
                },
                cx,
            ) {
                return false;
            }
            self.sessions[id].queue.pending.insert(token, message);
        } else if now {
            self.sessions[id].cancel();
            self.start_preview(id, message.text, cx);
        } else {
            self.sessions[id].queue.confirm_remove_all = false;
            self.sessions[id].queue.items.push(Item {
                entry: token.to_string(),
                text: message.text,
                editable: true,
            });
            self.advance_preview_queue(id, cx);
        }
        true
    }

    pub(crate) fn advance_preview_queue(&mut self, id: usize, cx: &mut Context<Self>) {
        let session = &mut self.sessions[id];
        if self.host.is_none()
            && !session.running
            && !session.waiting
            && let Some(text) = session.queue.next()
        {
            self.start_preview(id, text, cx);
        }
    }

    pub(crate) fn return_draft(
        &mut self,
        id: usize,
        mut text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // This also runs on delayed unqueue acknowledgements and failed sends.
        // Replacing the input now would discard the current IME transaction.
        if self.active == id && self.composer.is_composing(cx) {
            let stashed = self.sessions[id].stash.stash_returned_text(text);
            let notice = if stashed {
                self.theme.tr(
                    "Message stashed. Finish composing before restoring it.",
                    "消息已暂存，可在组字完成后恢复。",
                )
            } else {
                self.theme.tr(
                    "Stash full. The message will return to your draft after composition.",
                    "暂存草稿箱已满，消息将在组字结束后放回草稿。",
                )
            };
            self.notice(notice, cx);
            return;
        }
        let current = if self.active == id {
            self.composer.value(cx)
        } else {
            std::mem::take(&mut self.sessions[id].draft)
        };
        if !current.is_empty() {
            text.push('\n');
            text.push_str(&current);
        }
        if self.active == id {
            self.composer.set_value(text, window, cx);
        } else {
            self.sessions[id].draft = text;
        }
    }

    pub(crate) fn flush_returned_draft(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active == id && self.composer.is_composing(cx) {
            return false;
        }
        let Some(text) = self.sessions[id].stash.take_deferred_return() else {
            return false;
        };
        self.return_draft(id, text, window, cx);
        true
    }

    pub(crate) fn remove_queued(
        &mut self,
        entry: &str,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        if self.is_queue_entry_busy_live(id, entry) {
            return;
        }
        let queue = &self.sessions[id].queue;
        if queue.editing.contains_key(entry) {
            return;
        }
        if self.host.is_some() {
            let Some(item) = queue.items.iter().find(|item| item.entry == entry) else {
                return;
            };
            let copy = if !edit {
                None
            } else if self.live.is_none() || item.editable {
                Some(Submission::plain(item.text.clone()))
            } else if let Some(message) = queue.confirmed.get(entry) {
                Some(message.clone())
            } else {
                self.notice(
                    self.theme.tr(
                        "The original draft is unavailable. Send or remove this queued message instead.",
                        "没有可恢复的原始草稿，仍可发送或移除此排队消息。",
                    ),
                    cx,
                );
                return;
            };
            if self.send_host(
                Request::Unqueue {
                    entry: entry.to_string(),
                },
                cx,
            ) && let Some(message) = copy
            {
                self.sessions[id]
                    .queue
                    .editing
                    .insert(entry.to_owned(), message);
            }
        } else if let Some(text) = self.sessions[id].queue.take(entry)
            && edit
        {
            self.return_draft(id, text, window, cx);
        }
        if edit {
            self.composer.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn send_queued_now(&mut self, entry: &str, cx: &mut Context<Self>) {
        let id = self.active;
        if self.sessions[id].waiting {
            self.notice(
                self.theme.tr(
                    "Answer the pending request first.",
                    "请先处理待审批的请求。",
                ),
                cx,
            );
            return;
        }
        let target = &self.sessions[id];
        if !target.running
            || target.queue.editing.contains_key(entry)
            || self.is_queue_entry_busy_live(id, entry)
            || !target.queue.items.iter().any(|item| item.entry == entry)
        {
            return;
        }
        if self.host.is_some() {
            self.send_host(
                Request::SendNow {
                    entry: entry.to_owned(),
                },
                cx,
            );
        } else if let Some(text) = self.sessions[id].queue.take(entry) {
            if self.sessions[id].running {
                self.sessions[id].cancel();
            }
            self.start_preview(id, text, cx);
        }
        cx.notify();
    }

    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        if self.host.is_some() {
            self.send_host(Request::Resume, cx);
        } else {
            self.sessions[self.active].queue.paused = false;
            self.advance_preview_queue(self.active, cx);
        }
        cx.notify();
    }

    fn queue_control(
        &self,
        id: &'static str,
        label: impl Into<gpui::SharedString>,
        session: usize,
        click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let label = label.into();
        row()
            .id(id)
            .h(px(24.))
            .pl(px(8.))
            .pr(px(6.))
            .gap(px(3.))
            .rounded(px(7.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("composer-muted"))
            .when(self.active == session, |button| {
                button
                    .role(gpui::Role::Button)
                    .aria_label(label.clone())
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-selected")).text_color(t.c("composer-ink")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if this.active == session {
                            click(this, window, cx);
                            cx.notify();
                        }
                    }))
            })
            .child(label)
    }

    fn queue_resume(&self, session: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        self.queue_control(
            "queue-resume",
            t.tr("Resume", "继续"),
            session,
            |this, _, cx| this.resume_queue(cx),
            cx,
        )
        .bg(t.c("composer-bg"))
        .text_color(t.c("composer-ink"))
    }

    fn queue_header(&self, session: usize, width: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let queue = &self.sessions[session].queue;
        let count = queue.items.len();
        let mut header = row()
            .flex_shrink_0()
            .h(px(32.))
            .min_w_0()
            .gap(px(4.))
            .pl(px(8.))
            .pr(px(5.))
            .text_color(t.c("composer-ink"));
        if queue.confirm_remove_all {
            let question = if t.zh {
                format!("移除全部 {count} 条排队的消息？")
            } else {
                format!("Remove all {count} queued messages?")
            };
            return header
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(div().min_w_0().truncate().child(question))
                        .when(width >= 460., |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.c("composer-muted"))
                                    .child(t.tr("This can't be undone", "移除后不能恢复")),
                            )
                        }),
                )
                .child(self.queue_control(
                    "queue-cancel-remove",
                    t.tr("Cancel", "取消"),
                    session,
                    move |this, _, _| this.sessions[session].queue.confirm_remove_all = false,
                    cx,
                ))
                .child(
                    self.queue_control(
                        "queue-confirm-remove",
                        t.tr("Remove all", "全部移除"),
                        session,
                        move |this, window, cx| {
                            let q = &mut this.sessions[session].queue;
                            if !std::mem::take(&mut q.confirm_remove_all) {
                                return;
                            }
                            let ids: Vec<_> =
                                q.items.iter().map(|item| item.entry.clone()).collect();
                            if this.live.is_some() {
                                this.discard_queued_undo(session, cx);
                            }
                            for id in ids {
                                this.remove_queued(&id, false, window, cx);
                            }
                            this.composer.focus(window, cx);
                        },
                        cx,
                    )
                    .text_color(t.c("danger"))
                    .bg(t.c("danger").opacity(0.08)),
                );
        }
        let title = if t.zh {
            format!("排队 {count} 条")
        } else {
            format!("{count} queued")
        };
        let note = if queue.paused {
            t.tr(
                "Paused · resume to send them top to bottom",
                "已暂停，点继续后从上往下依次发出",
            )
        } else if self.sessions[session].running
            && !self.sessions[session].waiting
            && self.live_queue_steering(session)
        {
            t.tr(
                "Steer supported · Click ↵ to send into this turn",
                "支持引导插队 · 点 ↵ 立即插入当前对话",
            )
        } else {
            t.tr(
                "Sent top to bottom after this turn",
                "这一轮结束后从上往下依次发出",
            )
        };
        header = header
            .when(width > 300., |h| {
                h.child(icon(
                    "LeftToRightListNumberIcon",
                    15.,
                    t.c("composer-muted"),
                ))
            })
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .when(width >= 430., |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("composer-muted"))
                                .child(format!("· {note}")),
                        )
                    }),
            );
        if queue.paused {
            header = header.child(self.queue_resume(session, cx));
        }
        header
            .child(self.queue_control(
                "queue-remove-all",
                t.tr("Remove all", "全部移除"),
                session,
                move |this, _, _| this.sessions[session].queue.confirm_remove_all = true,
                cx,
            ))
            .child(
                self.queue_control(
                    "queue-expand",
                    t.tr("Hide", "收起"),
                    session,
                    Self::close_queue_fan,
                    cx,
                )
                .aria_expanded(true)
                .child(icon("ArrowDown01Icon", 12., t.c("composer-muted"))),
            )
    }

    fn queue_actions(&self, session: usize, index: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let target = &self.sessions[session];
        let queue = &target.queue;
        let item = &queue.items[index];
        let mut actions = row().gap(px(2.)).flex_shrink_0();
        let side = px(26. * t.ui_scale());
        let focused = self.active == session;
        let busy = queue.editing.contains_key(&item.entry)
            || self.is_queue_entry_busy_live(session, &item.entry);
        let live_send = self
            .live
            .is_some()
            .then(|| self.live_queue_send_action(session, &item.entry));
        if let Some(send_state) = live_send {
            match send_state {
                QueueSendAction::Hidden => {}
                QueueSendAction::Checking => {
                    let tip = t.tr("Checking agent capabilities…", "正在检查智能体能力…");
                    actions = actions.child(
                        row()
                            .id(("queue-action", index * 3))
                            .size(side)
                            .rounded(px(7.))
                            .justify_center()
                            .opacity(0.55)
                            .when(queue.items.len() > 1, |d| {
                                d.opacity(0.).group_hover("queue-row", |s| s.opacity(0.55))
                            })
                            .text_size(px(13.))
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                            .child("…"),
                    );
                }
                QueueSendAction::Busy { mode, this_entry } => {
                    let tip = match mode {
                        ImmediateMode::Steer => {
                            t.tr("Steering queued message…", "正在引导插队发送…")
                        }
                        ImmediateMode::SendNow => {
                            t.tr("Sending queued message now…", "正在立即发送排队消息…")
                        }
                    };
                    let button = row()
                        .id(("queue-action", index * 3))
                        .size(side)
                        .rounded(px(7.))
                        .justify_center()
                        .when(queue.items.len() > 1 && !this_entry, |d| {
                            d.opacity(0.)
                                .group_hover("queue-row", |s| s.opacity(0.5))
                                .in_focus(|s| s.opacity(0.5))
                        })
                        .when(this_entry, |d| d.opacity(0.75))
                        .text_size(px(if this_entry { 13. } else { 14. }))
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .child(if this_entry { "…" } else { "↵" });
                    actions = actions.child(button);
                }
                QueueSendAction::Ready {
                    mode,
                    shortcut_hint,
                } => {
                    let (label, base_tip) = match mode {
                        ImmediateMode::Steer => (
                            t.tr("Steer now", "引导插队"),
                            t.tr("Steer now: send into the running turn", "立即插入当前对话"),
                        ),
                        ImmediateMode::SendNow => (
                            t.tr("Send now", "立即发送"),
                            t.tr(
                                "Stop this turn and send this message next",
                                "停止本轮，接着发送这条消息",
                            ),
                        ),
                    };
                    let tip: gpui::SharedString = if shortcut_hint {
                        let key = if cfg!(target_os = "macos") {
                            "⌘↵"
                        } else {
                            "Ctrl+Enter"
                        };
                        format!("{base_tip} · {key}").into()
                    } else {
                        base_tip.into()
                    };
                    let entry = item.entry.clone();
                    let button = row()
                        .id(("queue-action", index * 3))
                        .size(side)
                        .rounded(px(7.))
                        .justify_center()
                        .when(queue.items.len() > 1 && !busy, |d| {
                            d.opacity(0.)
                                .group_hover("queue-row", |s| s.opacity(1.))
                                .in_focus(|s| s.opacity(1.))
                        })
                        .when(focused && !busy, |d| {
                            d.cursor_pointer()
                                .role(gpui::Role::Button)
                                .aria_label(label)
                                .focusable()
                                .tab_stop(true)
                                .hover(|s| s.bg(t.c("bg-selected")))
                                .focus_visible(|s| s.opacity(1.).bg(t.c("control-on-tint")))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.active != session {
                                        return;
                                    }
                                    this.trigger_live_queue_send(session, &entry, mode, cx);
                                }))
                        })
                        .text_size(px(14.))
                        .child("↵");
                    actions = actions.child(button);
                }
            }
        } else if target.running && !target.waiting {
            let entry = item.entry.clone();
            let label = t.tr("Send now", "立即发送");
            let button = row()
                .id(("queue-action", index * 3))
                .size(side)
                .rounded(px(7.))
                .justify_center()
                .when(queue.items.len() > 1 && !busy, |d| {
                    d.opacity(0.)
                        .group_hover("queue-row", |s| s.opacity(1.))
                        .in_focus(|s| s.opacity(1.))
                })
                .when(focused && !busy, |d| {
                    d.cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .focusable()
                        .tab_stop(true)
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .focus_visible(|s| s.opacity(1.).bg(t.c("control-on-tint")))
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if this.active != session {
                                return;
                            }
                            this.send_queued_now(&entry, cx);
                        }))
                })
                .text_size(px(14.))
                .child("↵");
            actions = actions.child(button);
        }
        for (action, (symbol, label)) in [
            (
                "PencilEdit02Icon",
                t.tr("Edit in the composer", "在输入框中编辑"),
            ),
            ("Cancel01Icon", t.tr("Remove", "移除")),
        ]
        .into_iter()
        .enumerate()
        {
            let action = action + 1;
            if action == 1
                && self.live.is_some()
                && !item.editable
                && !queue.confirmed.contains_key(&item.entry)
            {
                continue;
            }
            let entry = item.entry.clone();
            let button = row();
            #[cfg(feature = "visual-tests")]
            let button = button.when(focused, |d| {
                crate::ui::test_target(d, &format!("queue-action-{index}-{action}"))
            });
            let button = button
                .id(("queue-action", index * 3 + action))
                .size(side)
                .rounded(px(7.))
                .justify_center()
                .when(busy, |d| d.opacity(0.4))
                .when(queue.items.len() > 1 && !busy, |d| {
                    d.opacity(0.)
                        .group_hover("queue-row", |s| s.opacity(1.))
                        .in_focus(|s| s.opacity(1.))
                })
                .when(focused && !busy, |d| {
                    d.cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .focusable()
                        .tab_stop(true)
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .focus_visible(|s| s.opacity(1.).bg(t.c("control-on-tint")))
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if this.active != session {
                                return;
                            }
                            match action {
                                1 => this.remove_queued(&entry, true, window, cx),
                                _ if this.live.is_some() => {
                                    this.sessions[session].queue.confirm_remove_all = false;
                                    this.remove_queued_with_undo(session, &entry, cx);
                                }
                                _ => this.remove_queued(&entry, false, window, cx),
                            }
                        }))
                });
            actions = actions.child(button.child(icon(symbol, 14., t.c("composer-muted"))));
        }
        actions
    }

    pub(crate) fn queue_feedback(
        &self,
        session: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.schedule_queue_capabilities(session, cx);
        let bars = self.queue_status_bars(session, width, cx);
        (!bars.is_empty()).then(|| col().p(px(4.)).gap(px(2.)).min_w_0().children(bars))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_bind_original_messages_to_entry_ids_even_when_labels_match() {
        let mut queue = Queue::default();
        let item = |entry: &str| Item {
            entry: entry.into(),
            text: "photo.png".into(),
            editable: false,
        };
        queue.pending.insert(10, "first".into());
        queue.pending.insert(11, "second".into());
        queue.accept(11, Some("b".into()));
        queue.replace(vec![item("a"), item("b")], false);
        queue.accept(10, Some("a".into()));
        queue.accept(10, Some("b".into()));
        assert_eq!(queue.confirmed["a"].text, "first");
        assert_eq!(queue.confirmed["b"].text, "second");
        queue.replace(vec![item("b"), item("c")], false);
        assert_eq!(queue.confirmed.len(), 1);
        assert_eq!(queue.confirmed["b"].text, "second");
        assert!(queue.interrupted().is_empty());
    }

    #[test]
    fn disconnect_only_restores_unacknowledged_messages_once() {
        let mut queue = Queue::default();
        queue.pending.insert(1, "ran immediately".into());
        queue.pending.insert(2, "waiting".into());
        queue.pending.insert(3, "queued".into());
        queue.accept(1, None);
        queue.accept(3, Some("known".into()));
        queue.editing.insert("editing".into(), "draft".into());
        let drafts = queue.interrupted();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].text, "waiting");
        assert_eq!(drafts[1].text, "draft");
        assert!(queue.interrupted().is_empty());
        assert_eq!(queue.confirmed["known"].text, "queued");
    }

    #[test]
    fn collapsed_stack_stops_growing_after_two_exposed_edges() {
        let mut queue = Queue::default();
        assert_eq!(queue.collapsed_height(1.), 0.);
        for (id, height) in [32., 38., 44., 44.].into_iter().enumerate() {
            queue.items.push(Item {
                entry: id.to_string(),
                text: id.to_string(),
                editable: true,
            });
            assert_eq!(queue.collapsed_height(1.), height);
            assert_eq!(queue.collapsed_height(1.25), height + 8.);
        }
    }

    #[test]
    fn a_host_queue_change_invalidates_an_open_removal_confirmation() {
        let item = |id: &str| Item {
            entry: id.to_owned(),
            text: "same text".into(),
            editable: true,
        };
        let mut queue = Queue::default();
        queue.replace(vec![item("a"), item("b")], false);
        queue.expanded = true;
        queue.confirm_remove_all = true;
        queue.replace(vec![item("a"), item("b")], false);
        assert!(queue.confirm_remove_all);
        queue.replace(vec![item("a"), item("c")], false);
        assert!(!queue.confirm_remove_all);
        assert!(queue.expanded);
        queue.confirm_remove_all = true;
        queue.take("a");
        assert!(!queue.confirm_remove_all);
        assert!(!queue.expanded);
        assert_eq!(queue.items, [item("c")]);
    }

    #[test]
    fn paused_queue_preserves_order_and_removes_by_id() {
        let mut queue = Queue::default();
        queue.replace(
            ["first", "second", "third"]
                .into_iter()
                .map(|text| Item {
                    entry: text.into(),
                    text: text.into(),
                    editable: true,
                })
                .collect(),
            false,
        );
        queue.pause();
        assert_eq!(queue.next(), None);
        assert_eq!(queue.take("second").as_deref(), Some("second"));
        assert_eq!(queue.take("second"), None);
        queue.paused = false;
        assert_eq!(queue.next().as_deref(), Some("first"));
        assert_eq!(queue.next().as_deref(), Some("third"));
        assert!(!queue.has_messages());
    }
}
