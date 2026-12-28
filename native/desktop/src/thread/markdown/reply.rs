//! A reply card belongs to an assistant entry. It never creates a review request.
mod chart;
mod content;
mod fields;
mod gallery;
mod info;
mod interactive;

use super::{CopiedTarget, MarkdownRenderCtx, SelectableId, SelectableText, media};
use crate::{
    Message, Session, Workbench,
    composer::Submission,
    reply_cards::{self, ReplyCard},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    ClipboardItem, Context, Div, Entity, FontWeight, MouseButton, Role, SharedString, Window, div,
    prelude::*, px,
};
use gpui_component::{input::TextareaState, slider::SliderState, tooltip::Tooltip};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
};

fn hash(value: impl Hash) -> usize {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish() as usize
}

pub(in crate::thread) struct Block {
    card: ReplyCard,
    pub(super) plain: SharedString,
    start: usize,
    len: usize,
    fingerprint: usize,
}

impl Block {
    pub(super) fn is_image_compare(&self) -> bool {
        self.card.kind == "compare" && self.card.images().nth(1).is_some()
    }
    pub(super) fn new(
        meta: &str,
        body: &str,
        done: bool,
        original: &str,
        start: usize,
        galleries: &mut Vec<media::Gallery>,
    ) -> Self {
        let card = reply_cards::parse(meta, body, done);
        let mut media = media::Collector::default();
        if card.kind == "gallery" {
            for path in gallery::image_paths(&card) {
                media.link(&path, true, start, galleries);
            }
        }
        let plain = crate::export::reply_cards::markdown(&card).into();
        Self {
            card,
            plain,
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
    table: bool,
    expanded: bool,
    page: usize,
    sort: Option<(usize, bool)>,
    picks: HashMap<usize, HashSet<usize>>,
    editors: HashMap<usize, Entity<TextareaState>>,
    sliders: HashMap<usize, Entity<SliderState>>,
    values: HashMap<usize, String>,
    pending: bool,
    failed: bool,
    sent: Option<String>,
    open: bool,
}

pub(in crate::thread) struct Place<'a> {
    pub session: &'a Session,
    pub anchor: Option<&'a str>,
    pub width: f32,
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
    ToggleTable,
    Expand,
    Reopen,
    Copy(String),
    Link(String),
    Page(usize),
    Sort(usize),
    Pick {
        row: usize,
        index: usize,
        many: bool,
    },
    Set(usize, String),
    Reset,
    Submit(String),
}

impl Target {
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
        let Some(Message::Assistant(raw)) = session.messages.get(self.message) else {
            return;
        };
        if self.id
            != card_id(
                session.reply_cards.scope,
                anchor,
                self.message,
                self.start,
                self.fingerprint,
            )
            || raw
                .get(self.start..self.start + self.len)
                .is_none_or(|s| hash(s) != self.fingerprint)
            || (this.settings.reply_cards == "off" && !matches!(action, Action::Page(_)))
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
                        || state
                            .editors
                            .values()
                            .any(|input| input.read(cx).is_composing())
                    {
                        return;
                    }
                    state.pending = true;
                    state.failed = false;
                    state.sent = Some(text.clone());
                    state.open = false;
                    memory.changed();
                }
                // A choice like /api is an answer, never a slash command.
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
                    Action::Expand => {
                        state.expanded = !state.expanded;
                        state.page = 0;
                    }
                    Action::ToggleTable => {
                        state.table = !state.table;
                        state.page = 0;
                    }
                    Action::Reopen => state.open = !state.open,
                    Action::Sort(col) => {
                        state.sort = match state.sort {
                            Some((current, true)) if current == *col => None,
                            Some((current, false)) if current == *col => Some((*col, true)),
                            _ => Some((*col, false)),
                        };
                        state.page = 0;
                    }
                    Action::Page(page) => state.page = *page,
                    Action::Pick { row, index, many } => {
                        let picks = state.picks.entry(*row).or_default();
                        if !picks.remove(index) {
                            if !many {
                                picks.clear();
                                state.editors.remove(row);
                                state.values.remove(row);
                            }
                            picks.insert(*index);
                        }
                    }
                    Action::Set(index, value) => {
                        state.values.insert(*index, value.clone());
                        state.editors.remove(index);
                    }
                    Action::Reset => {
                        state.values.clear();
                        state.editors.clear();
                        state.picks.clear();
                        state.sliders.clear();
                    }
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
    plain: bool,
    target: Target,
    t: Theme,
    width: f32,
    editable: bool,
    sequence: Cell<usize>,
    state: &'a mut State,
}

struct IconTool {
    glyph: &'static str,
    label: &'static str,
    accent: bool,
    pinned: bool,
    card_group: SharedString,
}

impl View<'_> {
    fn button(
        &self,
        label: impl Into<String>,
        action: Action,
        active: bool,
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
            .border_color(t.c(if active {
                "control-on"
            } else {
                "border-default"
            }))
            .bg(t.c(if primary {
                "primary-from"
            } else if active {
                "control-on-tint"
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

    fn icon_tool(
        &self,
        tool: IconTool,
        action: Action,
        cx: &mut Context<Workbench>,
    ) -> gpui::Stateful<Div> {
        let IconTool {
            glyph,
            label,
            accent,
            pinned,
            card_group,
        } = tool;
        let t = self.t;
        let s = t.ui_scale();
        let target = self.target;
        let sequence = self.sequence.get();
        self.sequence.set(sequence + 1);
        let enabled = !self.state.pending;
        let tip = SharedString::from(label);
        let glyph_color = if accent {
            t.c("success")
        } else {
            t.c("text-tertiary")
        };
        let slot = test_target(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px((26.0 * s).round()))
                .child(icon(glyph, 14.5 * s, glyph_color)),
            &format!("reply-card-{label}"),
        );
        div()
            .id(("reply-tool", hash((target.id, sequence))))
            .role(Role::Button)
            .aria_label(label)
            .flex()
            .items_center()
            .justify_center()
            .size(px((26.0 * s).round()))
            .rounded(px((7.0 * s).round()))
            .opacity(if pinned { 1.0 } else { 0.0 })
            .group_hover(card_group, |st| st.opacity(1.0))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|st| st.bg(t.c("bg-hover")))
                    .focus_visible(|st| {
                        st.opacity(1.0)
                            .border_1()
                            .border_color(t.c("focus-ring-color"))
                    })
                    .active(|st| st.opacity(0.75))
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if enabled && ev.click_count() <= 1 {
                    target.apply(&action, this, window, cx);
                }
            }))
            .child(slot)
    }
}

fn title(card: &ReplyCard, t: Theme) -> String {
    if !card.title().is_empty() {
        return card.title().to_owned();
    }
    match card.kind.as_str() {
        "choice" => t.tr("Choose an option", "选择方案"),
        "todo" => t.tr("To do", "待办事项"),
        "ask" => t.tr("Questions", "问题"),
        "form" => t.tr("Parameters", "参数"),
        "draft" => t.tr("Draft", "草稿"),
        "code" => card.option("file"),
        "files" => t.tr("Changed files", "变更文件"),
        "gallery" => t.tr("Gallery", "图片"),
        _ => "",
    }
    .to_owned()
}

pub(super) fn render(
    block: &Block,
    node: SelectableId,
    place: &mut Place<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    _galleries: &[media::Gallery],
    cx: &mut Context<Workbench>,
) -> Div {
    let t = ctx.theme;
    let card = &block.card;
    let memory = &place.session.reply_cards;
    let id = card_id(
        memory.scope,
        place.anchor,
        node.msg_ix,
        block.start,
        block.fingerprint,
    );
    let target = Target {
        session: ctx.session_ix,
        message: node.msg_ix,
        start: block.start,
        len: block.len,
        fingerprint: block.fingerprint,
        id,
    };
    let kind = card.kind.as_str();
    let plain = ctx.settings.reply_cards == "off";
    // An oversized grid must not multiply a single untrusted row into thousands
    // of native controls. Keep its full text available for search and copy.
    let too_wide = card.head.len() > 64 || card.rows.iter().any(|r| r.len() > 64);
    if kind == "app"
        || plain && (!card.done || matches!(kind, "code" | "draft"))
        || plain && matches!(kind, "compare" | "gallery") && card.images().next().is_some()
        || kind == "compare" && card.done && card.rows.is_empty() && !block.is_image_compare()
        || too_wide
        || !card.text.is_empty()
        || ctx.selection.borrow().find_marks.is_some()
    {
        let text = SelectableText::new(
            ("reply-plain", id as u64),
            node,
            block.plain.clone(),
            vec![],
            None,
            t.c("selection"),
            ctx.selection.clone(),
        );
        return col()
            .w_full()
            .min_w_0()
            .child(text)
            .when(kind == "app", |d| {
                d.child(
                    div()
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("HTML cards are not supported.", "暂不支持 HTML 卡片。")),
                )
            });
    }
    let interactive = matches!(kind, "choice" | "ask" | "todo" | "draft" | "form");
    let mut entries = memory.entries.borrow_mut();
    let mut scratch = State::default();
    let state = if card.done && interactive && !plain {
        entries.entry(id).or_insert_with(|| {
            let next = place.session.messages[node.msg_ix + 1..]
                .iter()
                .find_map(|msg| match msg {
                    Message::User(text) => Some(text.as_str()),
                    _ => None,
                });
            let mut state = State::default();
            if let Some(message) = next {
                interactive::restore(card, message, &mut state);
            }
            state
        })
    } else {
        entries.get_mut(&id).unwrap_or(&mut scratch)
    };
    let is_gallery = kind == "gallery" && !plain;
    let scale = t.ui_scale();
    let narrow_gallery = is_gallery && (place.width / scale) < 480.0;
    let gallery_pad_x = if narrow_gallery { 16.0 } else { 20.0 } * scale;
    let inner_width = if is_gallery {
        (place.width - gallery_pad_x * 2.0 - 2.0).max(64.0)
    } else {
        (place.width - 30.).max(64.)
    };
    let mut view = View {
        plain,
        target,
        t,
        width: inner_width,
        editable: place.focused
            && !place.session.archived
            && !place.session.subagent_read_only()
            && card.done
            && !plain,
        sequence: Cell::new(0),
        state,
    };
    let card_group: SharedString = format!("rc-card-{id}").into();
    let mut panel = col()
        .w_full()
        .min_w_0()
        .gap(px(if is_gallery { 14.0 * scale } else { 10. }))
        .font(ctx.settings.ui_font())
        .text_size(px(t.ui))
        .line_height(px(t.ui + 7.))
        .when(is_gallery, |d| {
            d.group(card_group.clone())
                .rounded(px((16.0 * scale).round()))
                .px(px(gallery_pad_x.round()))
                .pt(px(
                    (if narrow_gallery { 15.0 } else { 17.0 } * scale).round()
                ))
                .pb(px(
                    (if narrow_gallery { 16.0 } else { 19.0 } * scale).round()
                ))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
        })
        .when(!plain && !is_gallery, |d| {
            d.rounded(px(12.))
                .p(px(14.))
                .border_1()
                .border_color(t.c("thread-line-strong"))
                .bg(t.c("thread-card"))
        });
    let name = title(card, t);
    let mut head = if is_gallery {
        let count = gallery::item_count(card);
        let copied = ctx.copied == Some(CopiedTarget::ReplyCard(id));
        let expanded = view.state.expanded;
        let show_tools_pinned = copied || expanded;
        let aside_text = (card.done && count > 1).then(|| {
            if t.zh {
                format!("{count} 张")
            } else {
                format!("{count} pictures")
            }
        });
        let title_node = if !card.title().is_empty() {
            div()
                .flex_1()
                .min_w(px(60.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.0 * scale))
                .line_height(px(20.0 * scale))
                .text_color(t.c("text-primary"))
                .child(info::inline_weighted(
                    card.title(),
                    Some(FontWeight::SEMIBOLD),
                    t,
                ))
        } else if !card.done {
            div().flex_1().min_w(px(60.)).child(info::wait_bar(
                ("rc-gallery-title-wait", id),
                Some(180.0 * scale),
                16.0 * scale,
                t,
            ))
        } else {
            div()
                .flex_1()
                .min_w(px(60.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.0 * scale))
                .line_height(px(20.0 * scale))
                .text_color(t.c("text-primary"))
                .child(name.clone())
        };
        let mut tools = row()
            .absolute()
            .right(px((-4.0 * scale).round()))
            .top(px((-3.0 * scale).round()))
            .items_center()
            .gap(px(2.0))
            .pl(px(8.0 * scale))
            .when(show_tools_pinned, |d| d.bg(t.c("bg-surface")))
            .group_hover(card_group.clone(), |st| st.bg(t.c("bg-surface")));
        if card.done {
            tools = tools.child(view.icon_tool(
                IconTool {
                    glyph: if copied { "Tick02Icon" } else { "Copy01Icon" },
                    label: if copied {
                        t.tr("Copied", "已复制")
                    } else {
                        t.tr("Copy", "复制")
                    },
                    accent: copied,
                    pinned: show_tools_pinned,
                    card_group: card_group.clone(),
                },
                Action::Copy(block.plain.to_string()),
                cx,
            ));
            if count > 0 {
                tools = tools.child(view.icon_tool(
                    IconTool {
                        glyph: if expanded {
                            "ArrowShrink01Icon"
                        } else {
                            "ArrowExpand01Icon"
                        },
                        label: if expanded {
                            t.tr("Restore size", "恢复大小")
                        } else {
                            t.tr("Enlarge", "放大")
                        },
                        accent: false,
                        pinned: show_tools_pinned,
                        card_group: card_group.clone(),
                    },
                    Action::Expand,
                    cx,
                ));
            }
        }
        row()
            .relative()
            .w_full()
            .min_w_0()
            .min_h(px(20.0 * scale))
            .items_center()
            .gap(px(12.0 * scale))
            .child(title_node)
            .when_some(aside_text, |d, text| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.5 * scale))
                        .line_height(px(18.0 * scale))
                        .text_color(t.c("text-tertiary"))
                        .opacity(if show_tools_pinned { 0.0 } else { 1.0 })
                        .group_hover(card_group.clone(), |st| st.opacity(0.0))
                        .child(text),
                )
            })
            .when(card.done, |d| d.child(tools))
    } else {
        row().w_full().min_w_0().flex_wrap().gap(px(6.)).child(
            div()
                .flex_1()
                .min_w(px(60.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(t.ui + 1.))
                .child(name.clone()),
        )
    };
    if card.done && !plain && !is_gallery {
        if matches!(kind, "chart" | "stats" | "table")
            && !card.rows.is_empty()
            && card.rows.len() <= 256
        {
            let as_table = view.state.table ^ (kind == "table");
            head = head.child(view.button(
                if as_table {
                    t.tr("Chart", "图表")
                } else {
                    t.tr("Table", "表格")
                },
                Action::ToggleTable,
                false,
                true,
                cx,
            ));
        }
        if !interactive && !card.rows.is_empty() && (kind != "table" || card.rows.len() > 12) {
            head = head.child(view.button(
                if view.state.expanded {
                    t.tr("Collapse", "收起")
                } else {
                    t.tr("Expand", "展开")
                },
                Action::Expand,
                false,
                true,
                cx,
            ));
        }
        let copy = match kind {
            "code" => card.raw.clone(),
            "draft" => view
                .state
                .editors
                .get(&0)
                .map(|e| e.read(cx).text().to_string())
                .or_else(|| view.state.values.get(&0).cloned())
                .unwrap_or_else(|| card.raw.clone()),
            _ => block.plain.to_string(),
        };
        let copied = ctx.copied == Some(CopiedTarget::ReplyCard(id));
        head = head.child(view.button(
            if copied {
                t.tr("Copied", "已复制")
            } else {
                t.tr("Copy", "复制")
            },
            Action::Copy(copy),
            false,
            true,
            cx,
        ));
    }
    if !name.is_empty() || (card.done && !plain) {
        panel = panel.child(head);
    }
    if !plain
        && let Some(answer) = &view.state.sent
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
                .child(view.button(label, Action::Reopen, false, true, cx)),
        );
    }
    if !card.done && card.rows.is_empty() && card.raw.is_empty() {
        return panel.child(
            div()
                .text_color(t.c("text-secondary"))
                .child(t.tr("Drawing card…", "正在绘制卡片…")),
        );
    }
    let body = if kind == "code" {
        content::code(card, &view, ctx, cx)
    } else if plain
        || card.rows.len() > 256
        || (view.state.table && kind != "table")
        || (!view.state.table && kind == "table")
    {
        content::table(card, &view, cx)
    } else if interactive && card.done && view.editable {
        interactive::render(card, &mut view, place.window, cx)
    } else if kind == "draft" {
        div().child(card.raw.clone())
    } else if matches!(kind, "chart" | "table") {
        chart::render(card, id, view.width, t, cx)
            .unwrap_or_else(|| content::table(card, &view, cx))
    } else if matches!(
        kind,
        "stats" | "usage" | "points" | "compare" | "checks" | "steps" | "facts" | "timeline"
    ) && (!card.rows.is_empty() || block.is_image_compare())
    {
        info::render(card, id, view.width, ctx, cx)
    } else if kind == "gallery" {
        gallery::render(card, &view, ctx, node, view.state.expanded, cx)
    } else if matches!(kind, "links" | "files") {
        content::references(card, &view, cx)
    } else {
        content::table(card, &view, cx)
    };
    panel = panel.child(body);
    if !plain
        && !is_gallery
        && view.state.expanded
        && !view.state.table
        && kind != "table"
        && card.rows.len() <= 256
    {
        panel = panel.child(content::table(card, &view, cx));
    }
    if view.state.failed && !plain {
        panel = panel.child(div().text_color(t.c("danger")).child(t.tr(
            "Could not send. Edit your answer or try again.",
            "发送失败，请修改回答或重试。",
        )));
    }
    if !card.done {
        panel = panel.child(
            div()
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Receiving…", "接收中…")),
        );
    }
    if !card.option("note").is_empty() {
        panel = panel.child(
            div()
                .text_size(px(if is_gallery { 12.0 * scale } else { t.ui }))
                .line_height(px(if is_gallery { 18.0 * scale } else { t.ui + 7. }))
                .text_color(t.c(if is_gallery {
                    "text-tertiary"
                } else {
                    "text-secondary"
                }))
                .child(info::inline(card.option("note"), t)),
        );
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::super::{CachedMarkdown, MdBlockKind, command};
    use super::*;

    #[test]
    fn reply_card_fences_stream_in_place_without_becoming_commands() {
        let mut doc = CachedMarkdown::default();
        let mut source = "## Results\n\n~~~UI checks\n|Name|State|\n|One|done|\n|Tw".to_owned();
        doc.sync(&source);
        let MdBlockKind::Reply(block) = &doc.blocks[1].kind else {
            panic!("expected a card")
        };
        assert!(!block.card.done);
        assert_eq!(block.card.rows.len(), 1);
        source.push_str(
            "o|waiting|\n~~~\n\n```ui code\nlang: bash\necho card\n```\n\n```bash\necho real\n```",
        );
        doc.sync(&source);
        let MdBlockKind::Reply(block) = &doc.blocks[1].kind else {
            panic!("expected a card")
        };
        assert!(block.card.done);
        assert_eq!(block.card.rows.len(), 2);
        assert_eq!(
            command::extract_reply_command_from_markdown(&source, 0, false).as_deref(),
            Some("echo real")
        );
        assert!(command::extract_reply_command_from_markdown(&source, 1, false).is_none());
        doc.sync("````markdown\n```ui choice\n|A|B|\n```\n````");
        assert!(matches!(doc.blocks[0].kind, MdBlockKind::Code(_)));
    }

    #[test]
    fn reply_card_history_reopens_the_submitted_values_without_sending() {
        let ask = reply_cards::parse(
            "ask",
            "|Question|Options|Suggested|\n|Where|A,B|A|\n|Why|Slow,Fast|Slow|",
            true,
        );
        let mut state = State::default();
        interactive::restore(&ask, "Where B\nUnrelated message", &mut state);
        assert!(state.sent.is_none() && state.picks.is_empty());
        interactive::restore(&ask, "Where B\nWhy Other, custom reason", &mut state);
        assert_eq!(state.picks[&0], HashSet::from([1]));
        assert!(state.picks[&1].is_empty());
        assert_eq!(state.values[&1], "Other, custom reason");
        assert!(!state.pending);

        let form = reply_cards::parse(
            "form",
            "|参数|标识|控件|值|\n|时长|minutes|1..60 分钟|5|\n|日志|logs|switch|on|",
            true,
        );
        let mut state = State::default();
        interactive::restore(
            &form,
            "使用以下参数\n- 时长: 90 分钟\n- 日志: 关闭",
            &mut state,
        );
        assert!(state.sent.is_none() && state.values.is_empty());
        interactive::restore(
            &form,
            "使用以下参数\n- 时长: 20 分钟\n- 日志: 关闭",
            &mut state,
        );
        assert_eq!(state.values[&0], "20");
        assert_eq!(state.values[&1], "false");

        let draft = reply_cards::parse("draft", "to: QA\n---\nOriginal", true);
        let mut state = State::default();
        interactive::restore(
            &draft,
            "Use this draft\nTo: Someone else\n\nOriginal",
            &mut state,
        );
        assert!(state.sent.is_none());
        interactive::restore(
            &draft,
            "Use this draft\nTo: QA\n\nEdited\n\nText",
            &mut state,
        );
        assert_eq!(state.values[&0], "Edited\n\nText");
    }

    #[test]
    fn reply_card_identity_follows_a_paged_entry_and_isolates_duplicates() {
        let key = card_id(1, Some("entry"), 5, 0, 20);
        assert_eq!(key, card_id(1, Some("entry"), 21, 0, 20));
        assert_ne!(key, card_id(2, Some("entry"), 5, 0, 20));
        assert_ne!(key, card_id(1, Some("entry"), 5, 70, 20));
        assert_ne!(key, card_id(1, Some("entry"), 5, 0, 21));
        let mut state = State::default();
        let card = reply_cards::parse("choice", "|Option|Why|\n|A|one|\n|B|two|", true);
        interactive::restore(&card, "Another message", &mut state);
        assert!(state.sent.is_none());
        interactive::restore(&card, "B", &mut state);
        assert_eq!(state.sent.as_deref(), Some("B"));
        assert!(state.picks[&0].contains(&1));
        assert!(!state.pending);
    }
}
