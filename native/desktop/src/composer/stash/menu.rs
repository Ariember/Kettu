use super::{Prompt, Stash};
use crate::{
    Workbench,
    composer::{ComposerMenu, draft_quotes, inset_ring},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    Anchor, Bounds, ClipboardItem, Context, Div, FocusHandle, KeyDownEvent, MouseButton,
    MouseMoveEvent, Pixels, Point, Role, ScrollHandle, SharedString, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
pub(in crate::composer) struct Toolbar {
    save: bool,
    browse: bool,
    count: usize,
    compact: bool,
}

impl Toolbar {
    pub(in crate::composer) fn new(width: f32, save: bool, count: usize) -> Self {
        Self {
            save,
            browse: width > 420. || !save || count > 0,
            count,
            compact: width <= 330. && save && count > 0,
        }
    }

    fn browse_width(self, scale: f32) -> f32 {
        if self.count == 0 {
            28. * scale
        } else {
            (if self.compact { 28. } else { 33. } + if self.count < 10 { 7. } else { 14. }) * scale
        }
    }

    pub(in crate::composer) fn width(self, scale: f32) -> f32 {
        let mut content = if self.save { 28. * scale } else { 0. };
        if self.browse {
            content += self.browse_width(scale) + if self.save { 2. } else { 0. };
        }
        content + 4.
    }

    pub(in crate::composer) fn hide_permission_label(self, width: f32) -> bool {
        self.count > 0 && width <= 420.
    }
}

pub(in crate::composer) struct Menu {
    focus: FocusHandle,
    scroll: ScrollHandle,
    selected: Option<usize>,
    opened: bool,
    width: f32,
    card: Rc<Cell<Bounds<Pixels>>>,
    trigger_right: Rc<Cell<Pixels>>,
    pointer: Option<Point<Pixels>>,
}

impl Menu {
    pub(in crate::composer) fn new(cx: &mut Context<Workbench>) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::default(),
            selected: None,
            opened: false,
            width: 0.,
            card: Rc::default(),
            trigger_right: Rc::default(),
            pointer: None,
        }
    }

    pub(in crate::composer) fn reset(&mut self) {
        self.selected = None;
        self.opened = false;
        self.pointer = None;
    }

    pub(super) fn select(&mut self, index: usize, count: usize) {
        self.selected = count.checked_sub(1).map(|last| index.min(last));
        if let Some(selected) = self.selected {
            self.scroll.scroll_to_item(selected);
        }
    }

    pub(in crate::composer) fn measure_card(&self) -> impl IntoElement + use<> {
        let card = self.card.clone();
        gpui::canvas(move |bounds, _, _| card.set(bounds), |_, _, _, _| {})
            .absolute()
            .inset_0()
    }

    fn layout(&self, width: f32, scale: f32) -> (f32, f32, f32) {
        let rect = self.card.get();
        let menu_width = self.width.min(width).max(1.);
        let button_x = (self.trigger_right.get() - rect.left()).as_f32();
        let x = (button_x - menu_width).clamp(0., (width - menu_width).max(0.));
        let max_list = (rect.top().as_f32() - 90. * scale - 14.).clamp(32. * scale, 272. * scale);
        (x, menu_width, max_list)
    }
}

impl Prompt {
    fn label(&self, t: Theme) -> String {
        let text = self.text.trim();
        if !text.is_empty() {
            return text
                .chars()
                .take(128)
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
        if let Some(quote) = self.quotes.first() {
            return draft_quotes::quote_summary(&quote.text)
                .chars()
                .take(128)
                .collect();
        }
        let count = self.attachments.len();
        if t.zh {
            format!("{count} 个附件")
        } else if count == 1 {
            "1 attachment".into()
        } else {
            format!("{count} attachments")
        }
    }

    fn preview(&self) -> Option<SharedString> {
        // The input shows a bounded preview; the actual editor and its undo history stay untouched.
        let text = if self.quotes.is_empty() {
            self.text.trim().chars().take(1200).collect::<String>()
        } else {
            draft_quotes::compose_draft_with_quotes(&self.text, &self.quotes)
                .trim()
                .chars()
                .take(1200)
                .collect()
        };
        (!text.is_empty()).then(|| text.into())
    }
}

impl Stash {
    pub(in crate::composer) fn count(&self) -> usize {
        self.items.len()
    }

    fn menu_width(&self, t: Theme) -> f32 {
        let units = self
            .items
            .iter()
            .map(|p| {
                p.label(t)
                    .chars()
                    .map(|c| if c.is_ascii() { 7. } else { 13. })
                    .sum::<f32>()
            })
            .fold(0.0_f32, f32::max);
        let width = if self.items.is_empty() {
            if t.zh { 282. } else { 330. }
        } else {
            (units + 60.).clamp(224., 396.)
        };
        width * t.ui_scale()
    }
}

impl Workbench {
    pub(in crate::composer) fn prepare_stash_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.stash_menu.opened {
            return;
        }
        let stash = self.prompt_stash(self.active);
        let count = stash.items.len();
        let width = stash.menu_width(self.theme);
        let menu = &mut self.composer.stash_menu;
        menu.opened = true;
        menu.width = width;
        menu.select(0, count);
        menu.focus.focus(window, cx);
    }

    pub(in crate::composer) fn stash_preview(&self) -> Option<SharedString> {
        let i = self.composer.stash_menu.selected?;
        self.prompt_stash(self.active).items.get(i)?.preview()
    }

    fn copy_stash_row(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompt_stash(self.active).items.get(i).cloned() else {
            return;
        };
        let text = if prompt.quotes.is_empty() {
            Some(prompt.text)
        } else {
            self.composer
                .quote_clipboard
                .copy_all_quotes(&prompt.quotes, &prompt.text)
        };
        if let Some(text) = text.filter(|s| !s.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.notice(self.theme.tr("Copied", "已复制"), cx);
        }
    }

    pub(in crate::composer) fn stash_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer.open_menu != Some(ComposerMenu::Stash)
            || self.composer.is_composing(cx)
            || crate::keys::is_ime_preedit(&event.keystroke)
        {
            return false;
        }
        if crate::keys::matches_binding(&event.keystroke, "Alt+Shift+S") {
            if !event.is_held {
                self.stash_shortcut(window, cx);
            }
            return true;
        }
        if event.keystroke.key == "escape" {
            self.composer.open_menu = None;
            self.composer.focus(window, cx);
            cx.notify();
            return true;
        }
        if !self.composer.stash_menu.focus.is_focused(window) {
            return false;
        }
        let selected = self.composer.stash_menu.selected;
        if crate::keys::matches_binding(&event.keystroke, "Mod+C") {
            if let Some(i) = selected {
                self.copy_stash_row(i, cx);
            }
            return true;
        }
        if event.keystroke.modifiers != gpui::Modifiers::default() {
            return false;
        }
        let count = self.prompt_stash(self.active).count();
        let last = count.saturating_sub(1);
        let next = match event.keystroke.key.as_str() {
            "up" => selected.map_or(last, |i| i.saturating_sub(1)),
            "down" => selected.map_or(0, |i| i + 1),
            "home" => 0,
            "end" => last,
            "delete" | "backspace" => {
                if !event.is_held
                    && let Some(i) = selected
                {
                    self.remove_stashed(Some(i), cx);
                }
                return true;
            }
            "enter" | "space" => {
                if !event.is_held {
                    if let Some(i) = selected {
                        self.restore_stash(i, window, cx);
                    } else if count == 0 && !self.prompt_stash(self.active).removed.is_empty() {
                        self.undo_remove_stash(cx);
                    }
                }
                return true;
            }
            _ => return false,
        };
        self.composer.stash_menu.select(next, count);
        cx.notify();
        true
    }

    pub(in crate::composer) fn stash_toolbar(
        &self,
        toolbar: Toolbar,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let count = toolbar.count;
        let opened = focused && self.composer.open_menu == Some(ComposerMenu::Stash);
        let title = match (t.zh, count) {
            (_, 0) => t.tr("Prompt stash", "暂存箱").to_owned(),
            (true, _) => format!("已暂存 {count} 条提示词"),
            (false, 1) => "1 stashed prompt".to_owned(),
            _ => format!("{count} stashed prompts"),
        };
        let tip = if toolbar.save {
            t.tr("Prompt stash", "暂存箱")
        } else {
            t.tr("Prompt stash  Alt+Shift+S", "暂存箱  Alt+Shift+S")
        };
        let right = self.composer.stash_menu.trigger_right.clone();
        row()
            .gap(px(2.))
            .flex_shrink_0()
            .when(focused, |d| {
                d.on_children_prepainted(move |children, _, _| {
                    if let Some(bounds) = children.last() {
                        right.set(bounds.right());
                    }
                })
            })
            .when(toolbar.save, |d| {
                let label = t.tr("Stash draft  Alt+Shift+S", "暂存草稿  Alt+Shift+S");
                let reason = self.stash_blocker();
                d.child(
                    row()
                        .when(focused, |d| test_target(d, "stash-prompt"))
                        .id("stash-prompt")
                        .size(px(28. * scale))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(crate::composer::toolbar_button_radius()))
                        .when(focused, |d| {
                            d.role(Role::Button)
                                .aria_label(label)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(reason.unwrap_or(label)).build(window, cx)
                                })
                        })
                        .when(focused && reason.is_none(), |d| {
                            d.focusable()
                                .tab_stop(true)
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.stash_shortcut(window, cx)
                                }))
                        })
                        .when(reason.is_some(), |d| d.opacity(0.4))
                        .child(icon("ArchiveArrowDownIcon", 16., t.c("composer-muted"))),
                )
            })
            .when(toolbar.browse, |d| {
                d.child(
                    self.toolbar_menu_button(
                        "composer-stash-trigger",
                        ComposerMenu::Stash,
                        title,
                        focused,
                        cx,
                    )
                    .w(px(toolbar.browse_width(scale)))
                    .flex_shrink_0()
                    .gap(px(4.))
                    .justify_center()
                    .when(opened, |d| d.bg(t.c("bg-selected")))
                    .when(focused, |d| {
                        d.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    })
                    .child(icon(
                        "Archive02Icon",
                        16.,
                        t.c(if opened {
                            "composer-ink"
                        } else {
                            "composer-muted"
                        }),
                    ))
                    .when(count > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(12. * scale))
                                .text_color(t.c("composer-muted"))
                                .child(count.to_string()),
                        )
                    }),
                )
            })
    }

    pub(in crate::composer) fn render_stash_menu(
        &self,
        width: f32,
        swaps: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let stash = self.prompt_stash(self.active);
        let count = stash.items.len();
        let menu = &self.composer.stash_menu;
        let (x, menu_width, max_list) = menu.layout(width, scale);
        let undo = !stash.removed.is_empty();
        let disabled = self.stash_blocker().is_some() || self.composer.is_composing(cx);
        let mut body = col()
            .id("stash-body")
            .role(Role::Menu)
            .aria_label(t.tr("Prompt stash", "暂存箱"))
            .track_focus(&menu.focus)
            .text_size(px(t.ui))
            .min_w_0();
        if count == 0 {
            body = body.child(col().px(px(9.)).py(px(6.)).gap(px(3.))
                .child(t.tr("No stashed drafts", "没有暂存的草稿"))
                .when(!undo, |d| d.child(div()
                    .text_size(px(12. * scale))
                    .text_color(t.c("text-tertiary"))
                    .whitespace_normal()
                    .child(t.tr(
                        "Want to say something else first? Press Alt+Shift+S to put your draft here",
                        "写到一半想先说别的，按 Alt+Shift+S 收进来",
                    )))));
        } else {
            if swaps {
                body = body.child(
                    row()
                        .h(px(26. * scale))
                        .px(px(9.))
                        .text_size(px(12. * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Swap with what’s in the box", "和输入框里的互换")),
                );
            }
            let items = col()
                .id("stash-list")
                .min_w_0()
                .max_h(px(max_list))
                .overflow_y_scroll()
                .track_scroll(&menu.scroll)
                .on_hover(cx.listener(|this, over: &bool, _, cx| {
                    if !*over && this.composer.stash_menu.selected.take().is_some() {
                        this.composer.stash_menu.pointer = None;
                        cx.notify();
                    }
                }))
                .children(stash.items.iter().enumerate().map(|(i, item)| {
                    let selected = menu.selected == Some(i);
                    let label = item.label(t);
                    let held = item.attachments.len() + item.quotes.len();
                    let remove = t.tr("Remove", "删除");
                    row()
                        .id(("stashed", i))
                        .min_w_0()
                        .h(px(32. * scale))
                        .flex_shrink_0()
                        .rounded(px(7.))
                        .pr(px(5.))
                        .when(selected, |d| d.bg(t.c("bg-hover")))
                        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                            let menu = &mut this.composer.stash_menu;
                            if menu.pointer.replace(ev.position) != Some(ev.position)
                                && menu.selected != Some(i)
                            {
                                menu.selected = Some(i);
                                menu.focus.focus(window, cx);
                                cx.notify();
                            }
                        }))
                        .child(
                            row()
                                .id(("stash-restore", i))
                                .role(Role::MenuItem)
                                .aria_label(label.clone())
                                .aria_selected(selected)
                                .h_full()
                                .min_w_0()
                                .flex_1()
                                .pl(px(9.))
                                .when(disabled, |d| d.opacity(0.45))
                                .when(!disabled, |d| {
                                    d.cursor_pointer().on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.restore_stash(i, window, cx)
                                        },
                                    ))
                                })
                                .when(item.text.trim().is_empty(), |d| {
                                    d.text_color(t.c("text-tertiary"))
                                })
                                .child(div().min_w_0().truncate().child(label)),
                        )
                        .child(
                            row()
                                .w(px(36. * scale))
                                .justify_end()
                                .flex_shrink_0()
                                .gap(px(2.))
                                .when(!selected && held > 0 && !item.text.trim().is_empty(), |d| {
                                    d.text_size(px(12. * scale))
                                        .text_color(t.c("text-tertiary"))
                                        .child(icon(
                                            if item.attachments.is_empty() {
                                                "QuoteDownIcon"
                                            } else {
                                                "Attachment01Icon"
                                            },
                                            13.,
                                            t.c("text-tertiary"),
                                        ))
                                        .child(held.to_string())
                                })
                                .when(selected, |d| {
                                    d.child(
                                        row()
                                            .id(("remove-stash", i))
                                            .size(px(24. * scale))
                                            .rounded(px(6.))
                                            .justify_center()
                                            .role(Role::Button)
                                            .aria_label(remove)
                                            .focusable()
                                            .tab_stop(true)
                                            .focus_visible(|s| {
                                                s.shadow(inset_ring(t.c("focus-ring-color")))
                                            })
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-selected")))
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(remove).build(window, cx)
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                                window.prevent_default()
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.composer.stash_menu.focus.focus(window, cx);
                                                this.remove_stashed(Some(i), cx);
                                            }))
                                            .child(icon("Cancel01Icon", 14., t.c("text-tertiary"))),
                                    )
                                }),
                        )
                }));
            body = body.child(items);
        }
        if undo || count > 1 {
            let (label, glyph) = if !undo {
                (t.tr("Clear all", "清空"), "Delete02Icon")
            } else if stash.cleared {
                (t.tr("Undo clear", "撤销清空"), "ArrowTurnBackwardIcon")
            } else {
                (t.tr("Undo remove", "撤销删除"), "ArrowTurnBackwardIcon")
            };
            body = body
                .when(count > 0, |d| {
                    d.child(
                        div()
                            .my(px(5.))
                            .mx(px(9.))
                            .h(px(1.))
                            .bg(t.c("border-subtle")),
                    )
                })
                .child(
                    row()
                        .id(if undo { "stash-undo" } else { "stash-clear" })
                        .role(Role::MenuItem)
                        .aria_label(label)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                        .cursor_pointer()
                        .w_full()
                        .h(px(32. * scale))
                        .px(px(9.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .text_color(t.c(if undo { "control-on" } else { "text-secondary" }))
                        .hover(move |s| {
                            if undo {
                                s.bg(t.c("control-on-tint"))
                            } else {
                                s.bg(t.c("danger").opacity(0.08)).text_color(t.c("danger"))
                            }
                        })
                        .child(icon(
                            glyph,
                            15.,
                            t.c(if undo { "control-on" } else { "text-secondary" }),
                        ))
                        .child(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.composer.stash_menu.focus.focus(window, cx);
                            if undo {
                                this.undo_remove_stash(cx)
                            } else {
                                this.remove_stashed(None, cx)
                            }
                        })),
                );
        }
        div()
            .absolute()
            .top_0()
            .left(px(x))
            .child(self.render_popup_surface(
                ComposerMenu::Stash,
                "composer-stash-menu",
                Anchor::BottomLeft,
                menu_width,
                col().child(body),
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_toolbar_keeps_the_stash_accessible_when_it_holds_a_draft() {
        assert!(Toolbar::new(420., false, 0).browse);
        assert!(!Toolbar::new(420., true, 0).browse);
        assert!(Toolbar::new(421., true, 0).browse);
        let full = Toolbar::new(330., true, 12);
        assert!(full.save && full.browse && full.hide_permission_label(330.));
        assert!(full.width(1.) < Toolbar::new(500., true, 12).width(1.));
        assert!(!Toolbar::new(500., true, 1).hide_permission_label(500.));
    }
}
