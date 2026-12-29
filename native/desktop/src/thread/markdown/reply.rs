//! OpenUI answers are scoped to the assistant message. Only a confirmed
//! preview can turn a view event into a new user message.
mod openui;

use super::{CopiedTarget, MarkdownRenderCtx, SelectableId, SelectableText};
use crate::{
    Message, Session, Workbench,
    composer::Submission,
    thread::motion::CopyGlyph,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    ClipboardItem, Context, Div, FontWeight, MouseButton, Role, SharedString, Window, div,
    prelude::*, px,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

fn hash(value: impl Hash) -> usize {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish() as usize
}

pub(in crate::thread) struct Block {
    done: bool,
    pub(super) source: SharedString,
    start: usize,
    len: usize,
    fingerprint: usize,
}

impl Block {
    pub(super) fn new(body: String, done: bool, original: &str, start: usize) -> Self {
        Self {
            done,
            source: body.into(),
            start,
            len: original.len(),
            fingerprint: hash(original),
        }
    }
}

pub(crate) struct Memory {
    scope: usize,
    entries: RefCell<HashMap<usize, State>>,
    pub(crate) revision: Cell<u64>,
}

impl Default for Memory {
    fn default() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            scope: NEXT.fetch_add(1, Ordering::Relaxed),
            entries: Default::default(),
            revision: Default::default(),
        }
    }
}

impl Memory {
    fn changed(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }
    // Drop inputs and timer tasks when a snapshot replaces their source.
    // Pure streaming appends bypass snapshot reconciliation.
    pub(crate) fn reconcile(
        &mut self,
        messages: &[Message],
        anchors: &[Option<Box<str>>],
        from: usize,
        prepended: usize,
    ) {
        self.entries.get_mut().retain(|_, state| {
            let Some(mounted) = &state.openui else {
                return false;
            };
            let mut target = mounted.target.get();
            if target.message < from {
                return true;
            }
            target.message += prepended;
            let anchor = anchors.get(target.message).and_then(Option::as_deref);
            if !target.matches(self.scope, anchor, messages) {
                return false;
            }
            mounted.target.set(target);
            true
        });
    }

    pub(crate) fn settle(&self, key: usize, ok: bool) {
        if let Some(state) = self.entries.borrow_mut().get_mut(&key) {
            state.pending = false;
            state.failed = !ok;
            if !ok {
                state.sent = None;
            }
            self.changed();
        }
    }
}

#[derive(Default)]
struct State {
    openui: Option<openui::Mounted>,
    preview: Option<String>,
    source: bool,
    pending: bool,
    failed: bool,
    sent: Option<String>,
    open: bool,
}

pub(in crate::thread) struct Place<'a> {
    pub session: &'a Session,
    pub anchor: Option<&'a str>,
    pub focused: bool,
    pub window: &'a mut Window,
}

#[derive(Clone, Copy)]
struct Target {
    session: usize,
    message: usize,
    start: usize,
    len: usize,
    fingerprint: usize,
    id: usize,
}

fn card_id(
    scope: usize,
    anchor: Option<&str>,
    index: usize,
    start: usize,
    fingerprint: usize,
) -> usize {
    hash((
        scope,
        anchor,
        anchor.is_none().then_some(index),
        start,
        fingerprint,
    ))
}

enum Action {
    ToggleSource,
    Preview(Option<String>),
    Reopen,
    Copy(String),
    Link(String),
    Submit(String),
}

impl Target {
    fn matches(self, scope: usize, anchor: Option<&str>, messages: &[Message]) -> bool {
        self.id == card_id(scope, anchor, self.message, self.start, self.fingerprint)
            && matches!(messages.get(self.message), Some(Message::Assistant(raw))
                if raw.get(self.start..self.start + self.len).is_some_and(|s| hash(s) == self.fingerprint))
    }

    fn apply(
        self,
        action: &Action,
        this: &mut Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let Some(session) = this.sessions.get(self.session) else {
            return;
        };
        let anchor = this
            .host
            .as_ref()
            .and_then(|h| h.message_anchor(self.session, self.message));
        if this.settings.reply_cards == "off"
            || !self.matches(session.reply_cards.scope, anchor, &session.messages)
        {
            return;
        }
        let memory = &session.reply_cards;
        match action {
            Action::Copy(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.thread
                    .mark_copied(CopiedTarget::ReplyCard(self.id), cx);
                return;
            }
            Action::Link(path) => {
                this.request_thread_link(self.session, path, window, cx);
                return;
            }
            Action::Submit(text) => {
                if this.active != self.session
                    || session.archived
                    || session.subagent_read_only()
                    || text.trim().is_empty()
                {
                    return;
                }
                {
                    let mut entries = memory.entries.borrow_mut();
                    let Some(state) = entries.get_mut(&self.id) else {
                        return;
                    };
                    if state.pending
                        || (state.sent.is_some() && !state.open)
                        || state.preview.as_ref() != Some(text)
                    {
                        return;
                    }
                    state.pending = true;
                    state.failed = false;
                    state.sent = Some(text.clone());
                    state.open = false;
                    memory.changed();
                }
                // A response beginning with a slash is not a command.
                let mut message = Submission::plain(if text.starts_with('/') {
                    format!(" {text}")
                } else {
                    text.clone()
                });
                message.reply_card = Some(self.id);
                let sent = this.submit(message, false, window, cx);
                if !sent || this.host.is_none() {
                    this.sessions[self.session]
                        .reply_cards
                        .settle(self.id, sent);
                }
            }
            _ => {
                let mut entries = memory.entries.borrow_mut();
                let state = entries.entry(self.id).or_default();
                if state.pending {
                    return;
                }
                match action {
                    Action::ToggleSource => state.source = !state.source,
                    Action::Preview(answer) => {
                        state.preview.clone_from(answer);
                        state.failed = false;
                    }
                    Action::Reopen => state.open = true,
                    _ => unreachable!(),
                }
                memory.changed();
            }
        }
        if self.session == this.active {
            this.remeasure_thread_item(self.message);
        }
        this.redraw_chat(cx);
    }
}

struct View<'a> {
    target: Target,
    t: Theme,
    editable: bool,
    sequence: Cell<usize>,
    state: &'a mut State,
}

impl View<'_> {
    fn button(
        &self,
        label: impl Into<String>,
        action: Action,
        enabled: bool,
        cx: &mut Context<Workbench>,
    ) -> gpui::Stateful<Div> {
        let t = self.t;
        let label = label.into();
        let target = self.target;
        let sequence = self.sequence.get();
        self.sequence.set(sequence + 1);
        let enabled = enabled && !self.state.pending;
        let primary = matches!(action, Action::Submit(_));
        let node = div().child(label.clone());
        #[cfg(feature = "visual-tests")]
        let node = crate::ui::test_target(node, &format!("reply-card-{label}"));
        div()
            .id(("reply-action", hash((target.id, sequence))))
            .role(Role::Button)
            .aria_label(label)
            .max_w_full()
            .min_w_0()
            .px(px(9.))
            .py(px(4.))
            .rounded(px(7.))
            .text_size(px(t.ui))
            .line_height(px(t.ui + 6.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c(if primary {
                "primary-from"
            } else {
                "bg-surface"
            }))
            .text_color(t.c(if primary {
                "primary-foreground"
            } else {
                "text-primary"
            }))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_color(t.c("focus")))
                    .hover(|s| {
                        s.bg(t.c(if primary {
                            "primary-hover-from"
                        } else {
                            "bg-hover"
                        }))
                    })
                    .active(|s| s.opacity(0.8))
            })
            .when(!enabled, |d| d.opacity(0.55))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if enabled && ev.click_count() <= 1 {
                    target.apply(&action, this, window, cx);
                }
            }))
            .child(node)
    }
}

pub(super) fn render(
    block: &Block,
    node: SelectableId,
    place: &mut Place<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = ctx.theme;
    let memory = &place.session.reply_cards;
    let id = card_id(
        memory.scope,
        place.anchor,
        node.msg_ix,
        block.start,
        block.fingerprint,
    );
    let source = || {
        div().w_full().min_w_0().child(SelectableText::new(
            ("reply-source", id as u64),
            node,
            block.source.clone(),
            vec![],
            None,
            t.c("selection"),
            ctx.selection.clone(),
        ))
    };
    if ctx.settings.reply_cards == "off" || ctx.selection.borrow().find_marks.is_some() {
        return source();
    }
    let panel = col()
        .w_full()
        .min_w_0()
        .gap(px(10.))
        .font(ctx.settings.ui_font())
        .text_size(px(t.ui))
        .line_height(px(t.ui + 7.))
        .rounded(px(12.))
        .p(px(14.))
        .border_1()
        .border_color(t.c("thread-line-strong"))
        .bg(t.c("thread-card"));
    if !block.done {
        return panel.child(
            div()
                .text_color(t.c("text-secondary"))
                .child(t.tr("Receiving interactive answer…", "正在接收交互内容…")),
        );
    }
    let target = Target {
        session: ctx.session_ix,
        message: node.msg_ix,
        start: block.start,
        len: block.len,
        fingerprint: block.fingerprint,
        id,
    };
    let mut entries = memory.entries.borrow_mut();
    let mut view = View {
        target,
        t,
        editable: place.focused && !place.session.archived && !place.session.subagent_read_only(),
        sequence: Cell::new(0),
        state: entries.entry(id).or_default(),
    };
    if let Some(answer) = &view.state.sent
        && !view.state.open
    {
        let label = if view.state.pending {
            t.tr("Sending…", "发送中…")
        } else {
            t.tr("Edit answer", "修改回答")
        };
        return panel.child(
            row()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().truncate().child(answer.clone()))
                .child(view.button(label, Action::Reopen, true, cx)),
        );
    }
    let tool = |key: &'static str, label: &'static str, action: Action| {
        let button = row();
        #[cfg(feature = "visual-tests")]
        let button = test_target(button, &format!("reply-card-{label}"));
        super::toolbar_button(button.id((key, id)), label, t).on_click(cx.listener(
            move |this, ev: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if ev.click_count() <= 1 {
                    target.apply(&action, this, window, cx);
                }
            },
        ))
    };
    let (toggle_label, glyph) = if view.state.source {
        (t.tr("Preview", "预览"), "ViewIcon")
    } else {
        (t.tr("Source", "源码"), "CodeIcon")
    };
    let copied = ctx.copied == Some(CopiedTarget::ReplyCard(id));
    let copy_label = if copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy", "复制")
    };
    let head = row()
        .w_full()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child("OpenUI"),
        )
        .child(
            tool("reply-toggle-source", toggle_label, Action::ToggleSource).child(icon(
                glyph,
                16.,
                t.c("icon-default"),
            )),
        )
        .child(
            tool(
                "reply-copy",
                copy_label,
                Action::Copy(block.source.to_string()),
            )
            .child(CopyGlyph { copied, t }),
        );
    let body = if view.state.source {
        source()
    } else {
        openui::render(block, &mut view, place.window, cx)
    };
    panel.child(head).child(body).when(view.state.failed, |el| {
        el.child(div().text_color(t.c("danger")).child(t.tr(
            "Could not send. Edit your answer or try again.",
            "发送失败，请修改回答或重试。",
        )))
    })
}

#[cfg(test)]
mod tests {
    use super::super::{CachedMarkdown, MdBlockKind, command};
    use super::*;

    #[test]
    fn reply_cards_only_mount_top_level_openui_and_keep_command_indices() {
        let mut doc = CachedMarkdown::default();
        let mut source = "## Results\n\n~~~openui\nroot=Text(\"hello\")".to_owned();
        doc.sync(&source);
        let MdBlockKind::Reply(block) = &doc.blocks[1].kind else {
            panic!("expected OpenUI")
        };
        assert!(!block.done);
        source.push_str("\n~~~\n\n~~~bash\necho real\n~~~");
        doc.sync(&source);
        let MdBlockKind::Reply(block) = &doc.blocks[1].kind else {
            panic!("expected OpenUI")
        };
        assert!(block.done);
        assert_eq!(block.source.trim(), "root=Text(\"hello\")");
        assert_eq!(
            command::extract_reply_command_from_markdown(&source, 0, false).as_deref(),
            Some("echo real")
        );
        assert!(command::extract_reply_command_from_markdown(&source, 1, false).is_none());
        for example in [
            "~~~~markdown\n~~~openui\nroot=Text(\"hello\")\n~~~\n~~~~",
            "~~~ui chart\n|X|Y|\n~~~",
            "~~~openui example\nroot=Text(1)\n~~~",
        ] {
            doc.sync(example);
            assert!(matches!(doc.blocks[0].kind, MdBlockKind::Code(_)));
        }
    }

    #[test]
    fn reply_card_identity_follows_a_paged_entry_and_isolates_duplicates() {
        let key = card_id(1, Some("entry"), 5, 0, 20);
        assert_eq!(key, card_id(1, Some("entry"), 21, 0, 20));
        assert_ne!(key, card_id(2, Some("entry"), 5, 0, 20));
        assert_ne!(key, card_id(1, Some("entry"), 5, 70, 20));
        assert_ne!(key, card_id(1, Some("entry"), 5, 0, 21));
    }
}
