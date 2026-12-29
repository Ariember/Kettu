use super::{Editor, Picker, Popup, Theme};
use crate::{
    servo_protocol::Choice,
    ui::{icon, row},
};
use gpui::{
    AnyElement, Keystroke, Role, ScrollStrategy, UniformListScrollHandle, div, prelude::*, px,
    uniform_list,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
};

pub(super) const ROW: f32 = 28.;

pub(super) struct Selection {
    // The cursor is a row index. Only the option IDs cross IPC.
    cursor: Cell<Option<usize>>,
    anchor: Cell<Option<usize>>,
    selected: RefCell<BTreeSet<usize>>,
    scroll: UniformListScrollHandle,
}

impl Selection {
    pub(super) fn new(options: &[Choice], selected: &[usize]) -> Self {
        let selected: BTreeSet<_> = selected.iter().copied().collect();
        let cursor = options
            .iter()
            .position(|o| !o.disabled && selected.contains(&o.id))
            .or_else(|| options.iter().position(|o| !o.disabled));
        let scroll = UniformListScrollHandle::new();
        if let Some(index) = cursor {
            scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        Self {
            cursor: Cell::new(cursor),
            anchor: Cell::new(cursor),
            selected: RefCell::new(selected),
            scroll,
        }
    }

    pub(super) fn answer(&self, options: &[Choice], multiple: bool) -> Option<Vec<usize>> {
        if multiple {
            let selected = self.selected.borrow();
            Some(
                options
                    .iter()
                    .filter(|o| selected.contains(&o.id))
                    .map(|o| o.id)
                    .collect(),
            )
        } else {
            let choice = options.get(self.cursor.get()?)?;
            (!choice.disabled).then(|| vec![choice.id])
        }
    }

    fn choose(&self, options: &[Choice], index: usize, multiple: bool, extend: bool) -> bool {
        let Some(choice) = options.get(index).filter(|o| !o.disabled) else {
            return false;
        };
        self.cursor.set(Some(index));
        if !multiple {
            return true;
        }
        let mut selected = self.selected.borrow_mut();
        if extend && let Some(anchor) = self.anchor.get() {
            for item in &options[index.min(anchor)..=index.max(anchor)] {
                if !item.disabled {
                    selected.insert(item.id);
                }
            }
        } else {
            self.anchor.set(Some(index));
            if !selected.remove(&choice.id) {
                selected.insert(choice.id);
            }
        }
        false
    }

    pub(super) fn key(&self, stroke: &Keystroke, options: &[Choice], multiple: bool) -> bool {
        let Some(current) = self.cursor.get() else {
            return false;
        };
        let shift = stroke.modifiers.shift;
        let end = options.len() - 1;
        let after = |start: usize| (start..options.len()).find(|i| !options[*i].disabled);
        let before = |start: usize| (0..=start).rev().find(|i| !options[*i].disabled);
        let next = match stroke.key.as_str() {
            "space" => return self.choose(options, current, multiple, shift),
            "a" if multiple && stroke.modifiers.control => {
                self.selected
                    .borrow_mut()
                    .extend(options.iter().filter(|o| !o.disabled).map(|o| o.id));
                return false;
            }
            "home" => after(0),
            "end" => before(end),
            "up" => before(current.saturating_sub(1)),
            "down" => after(current + 1),
            "pageup" => before(current.saturating_sub(8)).or_else(|| after(0)),
            "pagedown" => after(current.saturating_add(8)).or_else(|| before(end)),
            "tab" if shift => before(current.saturating_sub(1)),
            "tab" => after(current + 1),
            _ if !stroke.modifiers.control
                && !stroke.modifiers.alt
                && !stroke.modifiers.platform =>
            {
                let Some(text) = stroke.key_char.as_deref().filter(|s| !s.is_empty()) else {
                    return false;
                };
                let prefix = text.to_lowercase();
                (current + 1..options.len()).chain(0..=current).find(|i| {
                    let item = &options[*i];
                    !item.disabled
                        && item
                            .label
                            .chars()
                            .flat_map(char::to_lowercase)
                            .take(prefix.chars().count())
                            .eq(prefix.chars())
                })
            }
            _ => None,
        };
        if let Some(index) = next {
            if multiple && shift && stroke.key != "tab" {
                self.choose(options, index, true, true);
            }
            self.cursor.set(Some(index));
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        false
    }

    pub(super) fn list(&self, popup: &Rc<Popup>, count: usize, t: Theme) -> AnyElement {
        if count == 0 {
            return div()
                .text_center()
                .text_color(t.c("text-secondary"))
                .child(t.tr("No options", "没有可选项"))
                .into_any_element();
        }
        let popup = popup.clone();
        uniform_list("servo-choices", count, move |range, _, _| {
            let Picker::Select { options, .. } = &*popup.request else {
                unreachable!()
            };
            let Editor::Select(state) = &popup.editor else {
                unreachable!()
            };
            range
                .map(|index| {
                    let choice = &options[index];
                    let checked = state.selected.borrow().contains(&choice.id);
                    let active = state.cursor.get() == Some(index);
                    let clicked = popup.clone();
                    row()
                        .id(("servo-choice", index))
                        .role(Role::ListBoxOption)
                        .aria_label(choice.label.clone())
                        .aria_selected(checked)
                        .aria_position_in_set(index + 1)
                        .aria_size_of_set(count)
                        .w_full()
                        .h(px(ROW * t.ui_scale()))
                        .px(px(6.))
                        .gap(px(6.))
                        .rounded(px(5.))
                        .when(active, |d| {
                            d.aria_active_descendant().bg(t.c("bg-selected"))
                        })
                        .when(choice.disabled, |d| {
                            d.text_color(t.c("text-disabled"))
                                .aria_description(t.tr("Unavailable", "不可选"))
                                .cursor(gpui::CursorStyle::OperationNotAllowed)
                        })
                        .when(!choice.disabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(move |_, window, cx| {
                                    if !clicked.accepts_pointer(window) {
                                        return;
                                    }
                                    let Picker::Select {
                                        options, multiple, ..
                                    } = &*clicked.request
                                    else {
                                        unreachable!()
                                    };
                                    let Editor::Select(state) = &clicked.editor else {
                                        unreachable!()
                                    };
                                    if state.choose(
                                        options,
                                        index,
                                        *multiple,
                                        window.modifiers().shift,
                                    ) {
                                        clicked.finish(true, window);
                                    }
                                    window.refresh();
                                    cx.stop_propagation();
                                })
                        })
                        .child(div().w(px(15.)).flex_none().when(checked, |d| {
                            d.child(icon("Tick02Icon", 14., t.c("text-primary")))
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(choice.label.clone()),
                        )
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .min_h_0()
        .flex_1()
        .into_any_element()
    }
}
