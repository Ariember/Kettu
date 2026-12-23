//! Real plugin actions in thread message footers (`message.action` + `menu.item` with
//! `in: ["message"]`) and the floating text selection toolbar (`message.action` with
//! `on: ["selection"]`), aligned with upstream `message-slot.tsx` and `reply-selection.tsx`.

use gpui::{
    Anchor, AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, anchored, deferred, div, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Message, Workbench,
    composer::plugin_actions::{
        SlotFacts, menu_item_matches, plugin_slot_icon_name, slot_matches_when, text_subject,
    },
    market_live::slots::Entry,
    ui::{col, icon, row},
};

use super::cards::{float_shadows, with_shadows};

const MESSAGE_ACTIONS_FIT: usize = 2;
const SELECTION_ACTIONS_FIT: usize = 2;

#[derive(Clone)]
pub(super) enum ThreadPluginTextSource {
    Message(SharedString),
    Selection,
}

#[derive(Clone)]
pub(super) struct ThreadPluginMenu {
    pub(super) session_ix: usize,
    pub(super) pos: Point<Pixels>,
    pub(super) entries: Vec<Entry>,
    pub(super) source: ThreadPluginTextSource,
}

fn entry_tooltip(entry: &Entry) -> SharedString {
    match entry
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        Some(desc) => {
            SharedString::from(format!("{} · {} — {desc}", entry.title, entry.plugin_name))
        }
        None => SharedString::from(format!("{} · {}", entry.title, entry.plugin_name)),
    }
}

impl Workbench {
    fn invoke_plugin_slot_on_message_text(
        &mut self,
        entry: Entry,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.thread.plugin_menu = None;
        if let Some(subject) = text_subject(text) {
            self.invoke_plugin_slot(entry, subject, window, cx);
        }
        cx.notify();
    }

    pub(super) fn invoke_plugin_slot_on_selection(
        &mut self,
        session_ix: usize,
        entry: Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.thread.plugin_menu = None;
        let Some((start, end)) = self.thread.selection.borrow().ordered_range() else {
            cx.notify();
            return;
        };
        let catalog = self.build_range_catalog(session_ix, start.node.msg_ix..=end.node.msg_ix);
        let selected = self
            .thread
            .selection
            .borrow()
            .extract_selected_text(&catalog);
        let Some(subject) = text_subject(&selected) else {
            cx.notify();
            return;
        };
        self.thread.clear_selection();
        self.invoke_plugin_slot(entry, subject, window, cx);
        cx.notify();
    }

    /// Renders `message.action` (`from`, `on: "message"`) and `menu.item` (`in: "message"`)
    /// buttons for a user or assistant message action bar.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_message_plugin_actions(
        &self,
        from: &'static str,
        session_ix: usize,
        msg_ix: usize,
        focused: bool,
        hover_group: &'static str,
        always_visible: bool,
        make_text: impl FnOnce() -> SharedString,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let msg_facts = SlotFacts::message(from);
        let actions: Vec<Entry> = self
            .plugin_slots("message.action")
            .filter(|entry| slot_matches_when(entry, &msg_facts))
            .cloned()
            .collect();
        let menu_items: Vec<Entry> = self
            .plugin_slots("menu.item")
            .filter(|entry| menu_item_matches(entry, "message"))
            .cloned()
            .collect();
        if actions.is_empty() && menu_items.is_empty() {
            return Vec::new();
        }
        let text = make_text();

        let t = self.theme;
        let is_user = from == "user";
        let btn_h = if is_user { px(20.0) } else { px(22.0) };
        let btn_px = if is_user { px(5.0) } else { px(6.0) };
        let icon_sz = if is_user { 12.5 } else { 13.0 };
        let hover_bg = if is_user {
            t.c("bg-hover")
        } else {
            t.c("thread-hover")
        };
        let base_key = ((session_ix as u64) << 32) | ((msg_ix as u64) << 8);

        let fits = actions.len() <= MESSAGE_ACTIONS_FIT;
        let mut out: Vec<AnyElement> = Vec::new();

        if fits {
            for (ix, entry) in actions.iter().enumerate() {
                let glyph = plugin_slot_icon_name(entry.icon.as_deref());
                let tip = entry_tooltip(entry);
                let aria = SharedString::from(entry.title.clone());
                let entry_click = entry.clone();
                let text_click = text.clone();
                let btn = row()
                    .id(("msg-plug-act", base_key | (ix as u64)))
                    .role(gpui::Role::Button)
                    .aria_label(aria)
                    .opacity(if always_visible { 1.0 } else { 0.0 })
                    .group_hover(hover_group, |s| s.opacity(1.0))
                    .when(focused, |b| {
                        b.focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.opacity(1.0).bg(hover_bg))
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .gap(px(4.0))
                    .h(btn_h)
                    .px(btn_px)
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.invoke_plugin_slot_on_message_text(
                            entry_click.clone(),
                            &text_click,
                            window,
                            cx,
                        );
                    }))
                    .child(icon(glyph, icon_sz, t.c("thread-muted")));
                out.push(btn.into_any_element());
            }
        }

        let overflow: Vec<Entry> = if fits {
            menu_items
        } else {
            let mut combined = actions;
            combined.extend(menu_items);
            combined
        };

        if !overflow.is_empty() {
            let more_label = t.tr("More plugin actions", "更多插件操作");
            let text_menu = text;
            let btn = row()
                .id(("msg-plug-more", base_key | 0xfe))
                .role(gpui::Role::Button)
                .aria_label(more_label)
                .opacity(if always_visible { 1.0 } else { 0.0 })
                .group_hover(hover_group, |s| s.opacity(1.0))
                .when(focused, |b| {
                    b.focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.opacity(1.0).bg(hover_bg))
                })
                .tooltip(move |window, cx| Tooltip::new(more_label).build(window, cx))
                .gap(px(4.0))
                .h(btn_h)
                .px(btn_px)
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.thread.plugin_menu = Some(ThreadPluginMenu {
                            session_ix,
                            pos: ev.position,
                            entries: overflow.clone(),
                            source: ThreadPluginTextSource::Message(text_menu.clone()),
                        });
                        cx.notify();
                    }),
                )
                .child(icon("PuzzleIcon", icon_sz, t.c("thread-muted")));
            out.push(btn.into_any_element());
        }

        out
    }

    /// Renders `message.action` (`on: "selection"`) pills inside the floating text selection toolbar.
    pub(super) fn render_selection_plugin_actions(
        &self,
        session_ix: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let from = self
            .thread
            .selection
            .borrow()
            .ordered_range()
            .and_then(|(start, _)| {
                self.sessions
                    .get(session_ix)
                    .and_then(|s| s.messages.get(start.node.msg_ix))
            })
            .map(|msg| match msg {
                Message::User(_) => "user",
                _ => "agent",
            })
            .unwrap_or("agent");

        let facts = SlotFacts::selection(from);
        let actions: Vec<Entry> = self
            .plugin_slots("message.action")
            .filter(|entry| slot_matches_when(entry, &facts))
            .cloned()
            .collect();
        if actions.is_empty() {
            return Vec::new();
        }

        let t = self.theme;
        let mut out: Vec<AnyElement> = Vec::new();
        out.push(
            div()
                .flex_none()
                .w(px(1.0))
                .h(px(14.0))
                .mx(px(1.0))
                .bg(t.c("tooltip-fg").opacity(0.18))
                .into_any_element(),
        );

        if actions.len() <= SELECTION_ACTIONS_FIT {
            for (ix, entry) in actions.into_iter().enumerate() {
                let glyph = plugin_slot_icon_name(entry.icon.as_deref());
                let title = SharedString::from(entry.title.clone());
                let tip = entry_tooltip(&entry);
                let pill = row()
                    .id(("thread-sel-plug", ix as u64))
                    .role(gpui::Role::Button)
                    .aria_label(title.clone())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .gap(px(4.0))
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("tooltip-fg").opacity(0.14)))
                    // Prevent focus shift so the selection remains intact until click runs.
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.invoke_plugin_slot_on_selection(session_ix, entry.clone(), window, cx);
                    }))
                    .child(icon(glyph, 13.0, t.c("tooltip-fg")))
                    .child(title);
                out.push(pill.into_any_element());
            }
            return out;
        }

        let more_label = t.tr("Plugins", "插件");
        let more_pill = row()
            .id("thread-sel-plug-more")
            .role(gpui::Role::Button)
            .aria_label(more_label)
            .gap(px(4.0))
            .h(px(22.0))
            .px(px(7.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("tooltip-fg").opacity(0.14)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.thread.plugin_menu = Some(ThreadPluginMenu {
                        session_ix,
                        pos: ev.position,
                        entries: actions.clone(),
                        source: ThreadPluginTextSource::Selection,
                    });
                    cx.notify();
                }),
            )
            .child(icon("PuzzleIcon", 13.0, t.c("tooltip-fg")))
            .child(more_label);
        out.push(more_pill.into_any_element());
        out
    }

    /// Renders the deferred overflow popover for message/selection plugin actions outside
    /// virtualized rows and canvas prepaint.
    pub(super) fn render_thread_plugin_menu(
        &self,
        session_ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.thread.plugin_menu.as_ref()?;
        if menu.session_ix != session_ix || menu.entries.is_empty() {
            return None;
        }
        let t = self.theme;
        let pos = menu.pos;
        let source = menu.source.clone();
        let mut panel = col()
            .id("thread-plugin-actions-menu")
            .w(px(236.0))
            .max_h(px(300.0))
            .overflow_y_scroll()
            .p(px(4.0))
            .gap(px(2.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.thread.plugin_menu.take().is_some() {
                    cx.notify();
                }
            }));

        for (ix, entry) in menu.entries.iter().enumerate() {
            let glyph = plugin_slot_icon_name(entry.icon.as_deref());
            let title = entry.title.clone();
            let plugin = entry.plugin_name.clone();
            let entry_click = entry.clone();
            let source_click = source.clone();
            panel = panel.child(
                row()
                    .id(("thread-plug-menu-row", ix as u64))
                    .role(gpui::Role::MenuItem)
                    .w_full()
                    .h(px(30.0))
                    .px(px(8.0))
                    .gap(px(8.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        match &source_click {
                            ThreadPluginTextSource::Message(text) => {
                                this.invoke_plugin_slot_on_message_text(
                                    entry_click.clone(),
                                    text,
                                    window,
                                    cx,
                                );
                            }
                            ThreadPluginTextSource::Selection => {
                                this.invoke_plugin_slot_on_selection(
                                    session_ix,
                                    entry_click.clone(),
                                    window,
                                    cx,
                                );
                            }
                        }
                    }))
                    .child(
                        row()
                            .size(px(16.0))
                            .flex_shrink_0()
                            .justify_center()
                            .child(icon(glyph, 14.5, t.c("text-secondary"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(88.0))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(plugin),
                    ),
            );
        }

        let card = with_shadows(panel, float_shadows(t));
        Some(
            deferred(
                anchored()
                    .position(pos)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(card),
            )
            .with_priority(100)
            .into_any_element(),
        )
    }
}
