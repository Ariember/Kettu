//! A local edit forks the conversation on send. Test-host sessions can only
//! restore text to the composer because the preview protocol has no rewind.
use super::{CardContext, UserEditMode};
use crate::{
    Message, Page, Session, Workbench,
    host::MAX_PROMPT_UNITS,
    keys::matches_binding,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    Context, Div, Entity, EntityId, EntityInputHandler as _, Focusable as _, FontWeight,
    KeyDownEvent, MouseButton, Role, SharedString, Stateful, Subscription, Window, div, prelude::*,
    px,
};
use gpui_component::{
    Sizable as _,
    input::{Enter, Escape, InputEvent, RopeExt as _, Textarea, TextareaState},
    tooltip::Tooltip,
};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::thread) struct UserEdits(HashMap<usize, Edit>);

struct Edit {
    index: usize,
    source: SharedString,
    input: Entity<TextareaState>,
    _changes: Subscription,
}

// Preserve the draft verbatim, including its indentation. Count UTF-16 code
// units just like the adapter, before allocating a potentially large string.
fn copy_to_draft(text: &str, draft: &str) -> Option<String> {
    let already_there = draft == text
        || draft
            .strip_prefix(text)
            .is_some_and(|s| s.starts_with("\n\n"));
    let (first, gap, last) = if already_there {
        (draft, "", "")
    } else if draft.is_empty() {
        (text, "", "")
    } else {
        (text, "\n\n", draft)
    };
    let length = first.encode_utf16().count() + gap.len() + last.encode_utf16().count();
    (length <= MAX_PROMPT_UNITS).then(|| [first, gap, last].concat())
}

fn matches_source(session: &Session, index: usize, source: &str) -> bool {
    !session.archived
        && matches!(session.messages.get(index), Some(Message::User(text)) if text == source)
}

fn edited_session(session: &Session, index: usize, source: &str) -> Option<Session> {
    if !matches_source(session, index, source)
        || session.messages[..index].iter().any(Message::pending)
    {
        return None;
    }
    Some(Session::new(
        session.project.clone(),
        session.title.clone(),
        session.agent,
        session.messages[..index].to_vec(),
    ))
}

pub(super) fn action(
    card: CardContext<'_>,
    mode: UserEditMode,
    source: SharedString,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let CardContext {
        session_ix,
        msg_ix,
        t,
        ..
    } = card;
    if mode == UserEditMode::Steered {
        let reason = t.tr(
            "Can't edit a steered message. Edit the one that started this turn.",
            "插进去的话不能单独改，请改这一轮开头那条",
        );
        return test_target(row(), "steered-edit")
            .id(("usr-steered", msg_ix))
            .aria_label(reason)
            .tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
            .size(px(28. * t.ui_scale()))
            .flex_none()
            .justify_center()
            .opacity(0.5 * card.actions_opacity)
            .child(icon("Undo03Icon", 16., t.c("icon-default")));
    }
    let copy_only = mode == UserEditMode::HostCopyOnly;
    let label = if copy_only {
        t.tr("Copy to composer", "复制到输入框")
    } else {
        t.tr("Edit from here", "从这里重新编辑")
    };
    let button = if mode == UserEditMode::Cancelled {
        test_target(row(), "cancelled-edit")
            .id(("usr-edit", msg_ix))
            .role(Role::Button)
            .aria_label(label)
            .when(card.focused, |d| {
                d.focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("thread-hover")))
            })
            .h(px(24. * t.ui_scale()))
            .flex_none()
            .ml(px(-4.))
            .px(px(8.))
            .rounded(px(7.))
            .text_size(px(12. * t.ui_scale()))
            .text_color(t.c("link"))
            .cursor_pointer()
            .hover(|s| {
                s.bg(t.c("primary-from"))
                    .text_color(t.c("primary-foreground"))
            })
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(t.tr("Edit", "重新编辑"))
    } else {
        super::action_button(("usr-edit", msg_ix), label, card)
            .child(icon("Undo03Icon", 16., t.c("icon-default")))
            .when(copy_only, |el| {
                el.w_auto()
                    .px(px(6.))
                    .gap(px(4.))
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("thread-muted"))
                    .child(label)
            })
    };
    button.on_click(cx.listener(move |this, _, window, cx| {
        cx.stop_propagation();
        this.begin_message_edit(session_ix, msg_ix, source.clone(), window, cx);
    }))
}

impl Workbench {
    pub(crate) fn begin_message_edit(
        &mut self,
        session: usize,
        index: usize,
        source: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Chat
            || self.overlay.is_some()
            || (session != self.active && !self.split.contains(session))
        {
            return;
        }
        let t = self.theme;
        if !self
            .sessions
            .get(session)
            .is_some_and(|s| matches_source(s, index, &source))
        {
            self.notice(
                t.tr("This message changed. Try again.", "消息已更新，请重试。"),
                cx,
            );
            return;
        }
        if self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return;
        }
        self.focus_split(session, window, cx);
        self.thread.clear_selection();
        if self.live.is_some() {
            self.begin_live_rewind(session, index, source, window, cx);
            return;
        }
        if self.host.is_some() {
            let Some(draft) = copy_to_draft(&source, &self.composer.value(cx)) else {
                self.notice(crate::host::draft_limit_notice(t), cx);
                return;
            };
            self.composer.focus(window, cx);
            self.composer.set_value(draft, window, cx);
            self.notice(
                t.tr(
                    "Copied to the composer. The original conversation is unchanged.",
                    "已复制到输入框，原对话保持不变。",
                ),
                cx,
            );
            return;
        }
        if let Some(edit) = self.thread.user_edits.0.get(&session) {
            let other = edit.index != index;
            self.sessions[session].reveal(edit.index);
            edit.input.update(cx, |input, cx| input.focus(window, cx));
            if other {
                self.notice(
                    t.tr(
                        "Finish or cancel the current edit first.",
                        "请先完成或取消正在编辑的消息。",
                    ),
                    cx,
                );
            }
            return;
        }
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 7)
                .indent_with_tab(false)
                .submit_on_enter(false)
                .default_value(source.clone())
        });
        let changes = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this
                        .thread
                        .user_edits
                        .0
                        .get(&session)
                        .is_some_and(|edit| edit.input.entity_id() == input.entity_id())
                {
                    this.sessions[session]
                        .list
                        .remeasure_items(index..index + 1);
                    cx.notify();
                }
            },
        );
        input.update(cx, |state, cx| {
            let end = state.text().offset_to_position(state.text().len());
            state.set_cursor_position(end, window, cx);
        });
        self.thread.user_edits.0.insert(
            session,
            Edit {
                index,
                source,
                input,
                _changes: changes,
            },
        );
        self.sessions[session]
            .list
            .remeasure_items(index..index + 1);
        self.sessions[session].reveal(index);
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn message_edit_input(&self, session: usize) -> Option<Entity<TextareaState>> {
        self.thread
            .user_edits
            .0
            .get(&session)
            .map(|edit| edit.input.clone())
    }

    pub(crate) fn handle_message_edit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.page != Page::Chat || self.overlay.is_some() {
            return false;
        }
        let Some(edit) = self.thread.user_edits.0.get(&self.active) else {
            return false;
        };
        let state = edit.input.read(cx);
        if !state.focus_handle(cx).is_focused(window) {
            return false;
        }
        if state.is_composing() || event.keystroke.is_ime_in_progress() {
            // Leave the keystroke to the IME, skipping global shortcuts.
            return true;
        }
        if !matches_binding(&event.keystroke, "Esc") {
            return false;
        }
        self.finish_message_edit(self.active, edit.input.entity_id(), false, window, cx);
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    fn finish_message_edit(
        &mut self,
        session: usize,
        editor: EntityId,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Chat
            || self.overlay.is_some()
            || self.host.is_some()
            || (session != self.active && !self.split.contains(session))
        {
            return;
        }
        let Some(edit) = self
            .thread
            .user_edits
            .0
            .get(&session)
            .filter(|e| e.input.entity_id() == editor)
        else {
            return;
        };
        if edit.input.read(cx).is_composing() || self.composer.is_composing(cx) {
            return;
        }
        let index = edit.index;
        let fork = if send {
            let text = edit.input.read(cx).text().to_string();
            if text.trim().is_empty() {
                return;
            }
            let Some(branch) = edited_session(&self.sessions[session], index, &edit.source) else {
                self.notice(self.theme.tr(
                    "The earlier conversation changed or needs approval. Your edit is still here.",
                    "原对话已变化或有待处理的审批，编辑内容已保留。",
                ), cx);
                return;
            };
            Some((branch, text))
        } else {
            None
        };
        self.thread.user_edits.0.remove(&session);
        self.sessions[session]
            .list
            .remeasure_items(index..index + 1);
        self.focus_split(session, window, cx);
        if let Some((branch, text)) = fork {
            let id = self.sessions.len();
            self.sessions.push(branch);
            self.open_session(id, window, cx);
            self.start_preview(id, text, cx);
            let suffix = self.theme.tr("Edited", "重新编辑");
            self.sessions[id].title = format!("{} · {suffix}", self.sessions[id].title);
        } else {
            self.sessions[session].reveal(index);
            self.composer.focus(window, cx);
        }
        cx.notify();
    }
}

impl UserEdits {
    pub(super) fn render(&self, card: CardContext<'_>, cx: &mut Context<Workbench>) -> Option<Div> {
        let CardContext {
            session_ix: session,
            msg_ix: index,
            width,
            t,
            settings,
            ..
        } = card;
        let edit = self.0.get(&session).filter(|edit| edit.index == index)?;
        let editor = edit.input.entity_id();
        let state = edit.input.read(cx);
        let composing = state.is_composing();
        let can_send = !composing && state.text().chunks().any(|s| !s.trim().is_empty());
        let label = t.tr("Edit from here", "从这里重新编辑");
        let input = edit.input.clone();
        let line = t.prose * 1.55;
        let field = div()
            .id(("usr-edit-field", index))
            .w_full()
            .min_w_0()
            .mt(px(10.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .in_focus(|s| s.border_color(t.c("focus")))
            .font(settings.prose_font())
            .on_key_down(|event, _, cx| {
                // Text input and the thread share navigation and selection shortcuts.
                let key = &event.keystroke;
                if matches!(key.key.as_str(), "pageup" | "pagedown")
                    || ["Mod+A", "Mod+C", "Mod+Home", "Mod+End"]
                        .iter()
                        .any(|binding| matches_binding(key, binding))
                {
                    cx.stop_propagation();
                }
            })
            .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
                // Do not turn IME confirmation into a second send or a newline.
                if input.read(cx).is_composing() {
                    input.update(cx, |state, cx| state.unmark_text(window, cx));
                    cx.stop_propagation();
                } else if action.secondary || (!action.shift && this.settings.send_with_enter) {
                    this.finish_message_edit(session, editor, true, window, cx);
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
                this.finish_message_edit(session, editor, false, window, cx);
                cx.stop_propagation();
            }))
            .child(
                Textarea::new(&edit.input)
                    .aria_label(label)
                    .xsmall()
                    .appearance(false)
                    .bordered(false)
                    .w_full()
                    .min_h(px(line * 2.))
                    .max_h(px(line * 7.))
                    .text_size(px(t.prose))
                    .line_height(px(line))
                    .text_color(t.c("thread-ink")),
            );
        let mut actions = row()
            .w_full()
            .justify_end()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(12.));
        for send in [false, true] {
            let enabled = if send { can_send } else { !composing };
            actions = actions.child(button(index, send, enabled, t).when(enabled, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.finish_message_edit(session, editor, send, window, cx);
                }))
            }));
        }
        let panel = col()
            .id(("usr-edit-panel", index))
            .w(px((width * 0.8).max(350.).min(width.max(0.))))
            .max_w_full()
            .min_w_0()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(t.c("bg-subtle"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(13.5))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("thread-ink"))
                    .child(label),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(12.5))
                    .line_height(px(19.))
                    .text_color(t.c("composer-muted"))
                    .child(t.tr(
                        "Continue in a new local session. This conversation and its draft will stay here.",
                        "在新的本地会话中继续，原对话和草稿会保留。",
                    )),
            )
            .child(field)
            .child(actions);
        Some(col().w_full().min_w_0().items_end().child(panel))
    }
}

fn button(index: usize, send: bool, enabled: bool, t: Theme) -> Stateful<Div> {
    let (id, label) = if send {
        (
            "usr-edit-send",
            t.tr("Send in new session", "在新会话中发送"),
        )
    } else {
        ("usr-edit-cancel", t.tr("Cancel", "取消"))
    };
    row()
        .id((id, index))
        .role(Role::Button)
        .aria_label(label)
        .h(px(28.))
        .px(px(10.))
        .max_w_full()
        .justify_center()
        .rounded(px(7.))
        .text_size(px(13.))
        .line_height(px(20.))
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .border_color(t.c(if send {
            "primary-from"
        } else {
            "border-default"
        }))
        .bg(t.c(if send { "primary-from" } else { "bg-surface" }))
        .text_color(t.c(if send {
            "primary-foreground"
        } else {
            "text-primary"
        }))
        .when(enabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(t.c("focus")))
                .cursor_pointer()
                .hover(|s| {
                    s.bg(t.c(if send {
                        "primary-hover-from"
                    } else {
                        "bg-hover"
                    }))
                })
        })
        .when(!enabled, |el| el.opacity(0.45))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .child(div().truncate().child(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_copy_keeps_a_multiline_draft_and_counts_utf16_without_truncating() {
        let draft = "  草稿\n\n下一行  ";
        let combined = copy_to_draft("请修复 🦊", draft).unwrap();
        assert_eq!(combined, "请修复 🦊\n\n  草稿\n\n下一行  ");
        assert_eq!(copy_to_draft("请修复 🦊", &combined).unwrap(), combined);
        assert_eq!(copy_to_draft("message", "").as_deref(), Some("message"));
        let at_limit = "中".repeat(MAX_PROMPT_UNITS - 4);
        let full = copy_to_draft("🦊", &at_limit).unwrap();
        assert_eq!(full.encode_utf16().count(), MAX_PROMPT_UNITS);
        assert!(copy_to_draft("🦊!", &at_limit).is_none());
        assert!(copy_to_draft(&"🦊".repeat(MAX_PROMPT_UNITS / 2 + 1), "").is_none());
    }

    #[test]
    fn local_resend_keeps_the_source_history_and_draft_separate() {
        let mut original = Session::new(
            "Kettu".into(),
            "Original",
            "CodexMark",
            vec![
                Message::User("one".into()),
                Message::Assistant("first answer".into()),
                Message::User("two".into()),
                Message::Assistant("answer to keep".into()),
            ],
        );
        original.draft = "keep this draft".into();
        let history = original.messages.clone();
        let mut branch = edited_session(&original, 2, "two").unwrap();
        branch.start("修改后的内容 🦊".into());
        assert_eq!(branch.project, original.project);
        assert_eq!(branch.agent, original.agent);
        assert_eq!(&branch.messages[..2], &history[..2]);
        assert_eq!(branch.messages[2], Message::User("修改后的内容 🦊".into()));
        assert_eq!(branch.messages.len(), 3);
        assert_eq!(branch.list.item_count(), 3);
        assert!(branch.draft.is_empty());
        assert!(branch.running);
        assert_eq!(original.messages, history);
        assert_eq!(original.draft, "keep this draft");
        assert!(!original.running);
    }

    #[test]
    fn stale_or_archived_rows_cannot_be_resent() {
        let mut session = Session::new(
            "project".into(),
            "title",
            "ClaudeMark",
            vec![
                Message::User("current".into()),
                Message::Assistant("reply".into()),
            ],
        );
        assert!(edited_session(&session, 0, "old").is_none());
        assert!(edited_session(&session, 1, "reply").is_none());
        assert!(edited_session(&session, 5, "current").is_none());
        session.archived = true;
        assert!(edited_session(&session, 0, "current").is_none());
    }
}
