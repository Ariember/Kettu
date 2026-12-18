use crate::{
    Workbench,
    actions::Overlay,
    layout::BAND,
    ui::{col, icon, row},
};
use gpui::{AnyElement, Context, FontWeight, KeyDownEvent, Role, Window, div, prelude::*, px};
use gpui_component::input::Input;

impl Workbench {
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
            "escape" => self.dismiss(window, cx),
            "enter" if !event.is_held => self.pick_history(window, cx),
            "down" | "up" | "pagedown" | "pageup" | "home" | "end" => {
                if !menu && matches!(key, "home" | "end") {
                    return;
                }
                let count = self.history_rows(&self.history_filter(cx)).len() + usize::from(menu);
                if count > 0 {
                    let i = self.history.cursor;
                    let selected = match key {
                        "up" => (i.unwrap_or(0) + count - 1) % count,
                        "down" => i.map_or(0, |v| (v + 1) % count),
                        "pageup" => i.unwrap_or(0).saturating_sub(8),
                        "pagedown" => (i.unwrap_or(0) + 8).min(count - 1),
                        "home" => 0,
                        _ => count - 1,
                    };
                    self.history.cursor = Some(selected);
                    self.history.scroll.scroll_to_item(selected);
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
        let title = t.tr("History", "历史记录");
        let filter = self.history_filter(cx);
        let entries = self.history_rows(&filter);
        let count = entries.len();
        let mut list = col()
            .id("places")
            .w_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.history.scroll);
        for (i, place) in entries.into_iter().enumerate() {
            let offset = place.offset;
            list = list.child(
                row()
                    .id(("history-step", i))
                    .role(if menu.is_some() {
                        Role::MenuItem
                    } else {
                        Role::Button
                    })
                    .aria_label(place.title.clone())
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .h(px(32.))
                    .rounded(px(6.))
                    .gap(px(8.))
                    .px(px(8.))
                    .cursor_pointer()
                    .when(self.history.cursor == Some(i), |s| s.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go_to_history(offset, window, cx)
                    }))
                    .child(icon(place.icon, 14., t.c("shell-muted")))
                    .child(div().min_w_0().flex_1().truncate().child(place.title))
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
            let height = 75. + 32. * count as f32;
            let top = (BAND + 2.).max(at.y.as_f32() + 6.).min(h - height - 8.);
            let left = (at.x.as_f32() - 12.).clamp(8., (w - 308.).max(8.));
            let all = row()
                .id("history-all")
                .role(Role::MenuItem)
                .h(px(32.))
                .flex_shrink_0()
                .rounded(px(6.))
                .gap(px(8.))
                .px(px(8.))
                .cursor_pointer()
                .when(self.history.cursor == Some(count), |s| {
                    s.bg(t.c("bg-selected"))
                })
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
            return col()
                .id("history-menu")
                .role(Role::Menu)
                .aria_label(label)
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(300.))
                .p(px(4.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .rounded(px(10.))
                .shadow_lg()
                .occlude()
                .child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .text_color(t.c("text-tertiary"))
                        .text_size(px(t.ui - 1.))
                        .child(label),
                )
                .child(list)
                .child(div().h(px(1.)).my(px(3.)).bg(t.c("border-subtle")))
                .child(all)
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
        col()
            .id("history-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .relative()
            .w(px(440.))
            .max_h(px((h * 0.85).min(600.)))
            .p(px(20.))
            .gap(px(12.))
            .bg(t.c("shell-card"))
            .text_color(t.c("shell-ink"))
            .rounded(px(12.))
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
            )
            .into_any_element()
    }
}
