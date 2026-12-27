use crate::{
    Workbench,
    actions::Overlay,
    ui::{self, col, icon, motion, row, test_target},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, KeyDownEvent, MouseButton, Role, Stateful, Window, div,
    point, prelude::*, px,
};
use gpui_component::{input::Input, tooltip::Tooltip};

impl Workbench {
    pub(crate) fn history_button(&self, back: bool, cx: &Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let (id, label, glyph, enabled, shortcut, to) = if back {
            (
                "corner-history-back",
                t.tr("Back", "后退"),
                "ArrowLeft01Icon",
                self.can_back(),
                "Alt+Left",
                t.tr("Back to", "后退到"),
            )
        } else {
            (
                "corner-history-forward",
                t.tr("Forward", "前进"),
                "ArrowRight01Icon",
                self.can_forward(),
                "Alt+Right",
                t.tr("Forward to", "前进到"),
            )
        };
        let anchor = self.history.anchor(back);
        let owner = cx.weak_entity();
        let open =
            matches!(self.overlay, Some(Overlay::HistoryMenu(direction, _)) if direction == back);
        row()
            .w(px(24.))
            .h(px(28.))
            .rounded(px(8.))
            .justify_center()
            .flex_shrink_0()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(mark) = bounds.first() {
                    anchor.set(Some(point(
                        mark.center().x - px(12.),
                        mark.center().y + px(14.),
                    )));
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target(id, *mark);
                }
            })
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .aria_keyshortcuts(shortcut)
            .aria_expanded(open)
            .when(!open, |el| {
                el.tooltip(move |window, cx| {
                    let title = owner
                        .upgrade()
                        .and_then(|view| view.read(cx).history_destination(back));
                    let destination =
                        title.map_or_else(|| label.to_owned(), |title| format!("{to} {title}"));
                    Tooltip::new(format!("{destination}  {shortcut}")).build(window, cx)
                })
            })
            .when(open, |el| el.bg(t.c("shell-hover")))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.bg(t.c("control-on-tint")))
                    .hover(move |s| s.bg(t.c("shell-hover")))
                    .active(move |s| s.bg(t.c("bg-selected")))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.history_menu(back, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.hold_history(back, window, cx);
                        }),
                    )
                    .capture_any_mouse_up(cx.listener(|this, event: &gpui::MouseUpEvent, _, _| {
                        if event.button == MouseButton::Left {
                            this.history.cancel_hold();
                        }
                    }))
                    .on_hover(cx.listener(|this, over: &bool, _, _| {
                        if !*over {
                            this.history.cancel_hold();
                        }
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if !event.keystroke.modifiers.modified()
                            && matches!(event.keystroke.key.as_str(), "up" | "down")
                        {
                            cx.stop_propagation();
                            window.prevent_default();
                            this.history_menu(back, window, cx);
                            if event.keystroke.key == "up" {
                                this.history.cursor = Some(this.history_rows("").len());
                            } else {
                                this.history.cursor = Some(0);
                            }
                        }
                    }))
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            // Escape may have closed the held menu before the pointer was released.
                            if (!event.is_keyboard() && this.history.take_held())
                                || matches!(this.overlay, Some(Overlay::HistoryMenu(..)))
                            {
                                return;
                            }
                            this.sidebar.close_popups();
                            if back {
                                this.back(window, cx);
                            } else {
                                this.forward(window, cx);
                            }
                        }),
                    )
            })
            .when(!enabled, |el| el.opacity(0.38))
            .child(icon(glyph, 19., t.c("shell-muted")))
    }

    fn history_filter(&self, cx: &Context<Self>) -> String {
        if self.overlay == Some(Overlay::History) {
            self.query.read(cx).value().to_string()
        } else {
            String::new()
        }
    }

    pub(super) fn pick_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = matches!(self.overlay, Some(Overlay::HistoryMenu(..)));
        let entries = self.history_rows(&self.history_filter(cx));
        let i = self.history.cursor.unwrap_or(0);
        if let Some(entry) = entries.get(i) {
            self.go_to_history(entry.offset, window, cx);
        } else if menu {
            self.open_history(window, cx);
        }
    }

    pub(crate) fn history_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::keys::is_ime_preedit(&event.keystroke) || self.query.read(cx).is_composing() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let menu = matches!(self.overlay, Some(Overlay::HistoryMenu(..)));
        let mods = event.keystroke.modifiers;
        if mods.control || mods.platform || mods.alt {
            return;
        }
        match key {
            "escape" if !event.is_held => self.dismiss(window, cx),
            "enter" if !event.is_held => self.pick_history(window, cx),
            "down" | "up" | "pagedown" | "pageup" | "home" | "end" => {
                if !menu && matches!(key, "home" | "end") {
                    return;
                }
                let count = self.history_rows(&self.history_filter(cx)).len() + usize::from(menu);
                if count > 0 {
                    let i = self.history.cursor.filter(|&i| i < count);
                    let selected = match key {
                        "up" => (i.unwrap_or(0) + count - 1) % count,
                        "down" => i.map_or(0, |v| (v + 1) % count),
                        "pageup" => i.unwrap_or(0).saturating_sub(8),
                        "pagedown" => (i.unwrap_or(0) + 8).min(count - 1),
                        "home" => 0,
                        _ => count - 1,
                    };
                    self.history.cursor = Some(selected);
                    if !menu || selected + 1 < count {
                        self.history.scroll.scroll_to_item(selected);
                    }
                    cx.notify();
                }
            }
            "tab" if menu => self.dismiss(window, cx),
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn render_history(&self, w: f32, h: f32, cx: &mut Context<Self>) -> AnyElement {
        let menu = if let Some(Overlay::HistoryMenu(back, at)) = self.overlay {
            Some((back, at))
        } else {
            None
        };
        let t = self.theme;
        let scale = t.ui_scale();
        let item_height = (32. * scale).round().max(26.);
        let title = t.tr("History", "历史记录");
        let filter = self.history_filter(cx);
        let entries = self.history_rows(&filter);
        let count = entries.len();
        let cursor = self.history.cursor;
        let mut list = col()
            .id("places")
            .role(if menu.is_some() {
                Role::Group
            } else {
                Role::ListBox
            })
            .aria_label(title)
            .w_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.history.scroll);
        for (i, place) in entries.into_iter().enumerate() {
            let offset = place.offset;
            let selected = cursor == Some(i);
            let item = row();
            #[cfg(feature = "visual-tests")]
            let item = test_target(item, &format!("history-place-{i}"));
            list = list.child(
                item.id(("history-step", i))
                    .role(if menu.is_some() {
                        Role::MenuItem
                    } else {
                        Role::ListBoxOption
                    })
                    .aria_label(place.title.clone())
                    .aria_description(place.time.clone())
                    .aria_selected(selected)
                    .when(selected, |d| d.aria_active_descendant())
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .h(px(item_height))
                    .rounded(px(6.))
                    .gap(px(8.))
                    .px(px(8.))
                    .cursor_pointer()
                    .when(selected, |s| s.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .active(|s| s.bg(t.c("bg-selected")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go_to_history(offset, window, cx)
                    }))
                    .child(icon(place.icon, 15. * scale, t.c("shell-muted")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .when(offset == 0, |d| d.font_weight(ui::ui_medium(t)))
                            .child(place.title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("text-tertiary"))
                            .child(place.time),
                    ),
            );
        }
        if let Some((back, at)) = menu {
            let label = if back {
                t.tr("Back", "后退")
            } else {
                t.tr("Forward", "前进")
            };
            let width = (330. * scale).min((w - 16.).max(1.));
            let left = (at.x.as_f32() - 8.).clamp(8., (w - width - 8.).max(8.));
            let top = (at.y.as_f32() + 4.).min((h - 3. * item_height - 32.).max(8.));
            let room = (h - top - 8.).max(1.);
            let all = test_target(row(), "history-all")
                .id("history-all")
                .role(Role::MenuItem)
                .aria_label(t.tr("Show all history", "显示所有历史记录"))
                .aria_keyshortcuts("Ctrl+H")
                .aria_selected(cursor == Some(count))
                .h(px(item_height))
                .flex_shrink_0()
                .rounded(px(6.))
                .gap(px(8.))
                .px(px(8.))
                .cursor_pointer()
                .when(cursor == Some(count), |s| s.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, window, cx| this.open_history(window, cx)))
                .child(icon("Clock01Icon", 15., t.c("shell-muted")))
                .child(
                    div()
                        .flex_1()
                        .child(t.tr("Show all history", "显示所有历史记录")),
                )
                .child(
                    div()
                        .text_color(t.c("text-tertiary"))
                        .text_size(px(t.ui - 1.))
                        .child(if cfg!(target_os = "macos") {
                            "⌘Y"
                        } else {
                            "Ctrl+H"
                        }),
                );
            let panel = col()
                .id("history-menu")
                .role(Role::Menu)
                .aria_label(label)
                .w_full()
                .max_h(px(room))
                .p(px(4.))
                .bg(t.c("popover"))
                .border_1()
                .border_color(t.c("border-default"))
                .rounded(px(crate::settings::themes::radius("radius-popover", 10.)))
                .shadow_lg()
                .occlude()
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(8.))
                        .py(px(4.))
                        .text_color(t.c("text-tertiary"))
                        .text_size(px(t.ui - 1.))
                        .child(label),
                )
                .child(col().relative().min_h_0().child(list).child(ui::scrollbar(
                    "history-menu-bar",
                    &self.history.scroll,
                    t,
                )))
                .child(
                    div()
                        .flex_shrink_0()
                        .h(px(1.))
                        .my(px(3.))
                        .bg(t.c("border-subtle")),
                )
                .child(all);
            return div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .child(motion::enter(
                    panel,
                    "history-menu-enter",
                    (0., -4.),
                    140,
                    t,
                ))
                .into_any_element();
        }
        if count == 0 {
            let message = if t.zh {
                format!("没有与“{filter}”匹配的位置")
            } else {
                format!("No places match “{filter}”")
            };
            list = list.child(
                div()
                    .py(px(16.))
                    .px(px(10.))
                    .text_color(t.c("text-tertiary"))
                    .truncate()
                    .child(message),
            );
        }
        let dialog = col()
            .id("history-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .relative()
            .w(px((w - 32.).max(1.).min(640. * scale)))
            .max_h(px((h * 0.85).min(600. * scale)))
            .px(px(24.))
            .py(px(20.))
            .gap(px(14.))
            .bg(t.c("shell-card"))
            .text_color(t.c("shell-ink"))
            .rounded(px(crate::settings::themes::radius("radius-dialog", 12.)))
            .shadow(crate::ui::dialog_shadow(t))
            .overflow_hidden()
            .occlude()
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(t.ui + 2.))
                    .child(title),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(32.))
                    .px(px(9.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        Input::new(&self.query)
                            .id("history-filter")
                            .aria_label(t.tr("Search history", "搜索历史记录"))
                            .appearance(false)
                            .h(px(30.))
                            .cleanable(true),
                    ),
            )
            .child(
                col()
                    .relative()
                    .min_h_0()
                    .max_h(px((440. * scale).min(h * 0.60)))
                    .mx(px(-4.))
                    .child(list)
                    .child(crate::ui::scrollbar("history-bar", &self.history.scroll, t)),
            )
            .child(
                crate::shell::button("history-close", "Cancel01Icon", t.tr("Close", "关闭"), t)
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
            );
        motion::enter(dialog, "history-dialog-enter", (0., -6.), 160, t)
    }
}
