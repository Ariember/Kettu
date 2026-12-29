//! The picker is a sibling above the canvas. Focus stays on the surface so
//! Escape, F6 and a native focus change all reach the same cancellation path.
mod color;
mod select;

use super::{Command, Picker, Theme, view::View};
use crate::ui::{col, dialog_shadow, row};
use gpui::{AnyElement, Bounds, Keystroke, Pixels, Role, Window, div, point, prelude::*, px, size};
use std::{
    rc::{Rc, Weak},
    sync::Arc,
};

enum Editor {
    Select(select::Selection),
    Color(color::Color),
}

pub(super) struct Popup {
    view: Weak<View>,
    request: Arc<Picker>,
    editor: Editor,
}

pub(super) fn cancel(picker: &Picker) -> Command {
    match picker {
        Picker::Select { id, .. } => Command::Select {
            id: *id,
            selected: None,
        },
        Picker::Color { id, .. } => Command::Color { id: *id, rgb: None },
    }
}

fn anchor(request: &Picker) -> [f32; 4] {
    match request {
        Picker::Select { bounds, .. } | Picker::Color { bounds, .. } => *bounds,
    }
}

pub(super) fn valid(request: &Picker) -> bool {
    let [x, y, w, h] = anchor(request);
    x.is_finite()
        && y.is_finite()
        && (x + w).is_finite()
        && (y + h).is_finite()
        && w >= 0.
        && h >= 0.
}

fn placement(clip: Bounds<Pixels>, request: &Picker, scale: f32) -> Option<Bounds<Pixels>> {
    let [x, y, w, h] = anchor(request);
    let field = Bounds::new(point(px(x), px(y)), size(px(w.max(1.)), px(h.max(1.))));
    if clip.intersect(&field).is_empty() {
        return None;
    }
    let (width, height) = match request {
        Picker::Select {
            options, multiple, ..
        } => {
            let rows = options.len().clamp(1, 9) as f32;
            (
                w.max(224. * scale),
                (rows * select::ROW + if *multiple { 48. } else { 12. }) * scale,
            )
        }
        Picker::Color { .. } => (260. * scale, 180. * scale),
    };
    let width = px(width).min(clip.size.width);
    let height = px(height).min(clip.size.height);
    let left = field.left().max(clip.left()).min(clip.right() - width);
    let below = field.bottom() + px(3.);
    let above = field.top() - px(3.) - height;
    let top = if below + height <= clip.bottom() {
        below
    } else if above >= clip.top() {
        above
    } else {
        below.min(clip.bottom() - height).max(clip.top())
    };
    Some(Bounds::new(point(left, top), size(width, height)))
}

pub(super) fn sync(view: &Rc<View>, request: Option<Arc<Picker>>, t: Theme) -> Option<AnyElement> {
    let Some(request) = request else {
        view.picker.take();
        return None;
    };
    let Some(bounds) = placement(view.clip(), &request, t.ui_scale()) else {
        view.surface.answer_picker(&request, cancel(&request));
        view.picker.take();
        return None;
    };
    let mut current = view.picker.borrow_mut();
    if current
        .as_ref()
        .is_none_or(|p| !Arc::ptr_eq(&p.request, &request))
    {
        let editor = match &*request {
            Picker::Select {
                options, selected, ..
            } => Editor::Select(select::Selection::new(options, selected)),
            Picker::Color { rgb, .. } => Editor::Color(color::Color::new(*rgb)),
        };
        view.pointer.reset();
        view.keyboard.reset();
        view.ime.cancel(view);
        *current = Some(Rc::new(Popup {
            view: Rc::downgrade(view),
            request,
            editor,
        }));
    }
    current.as_ref().map(|popup| popup.render(bounds, t))
}

impl Popup {
    fn accepts_pointer(&self, window: &Window) -> bool {
        self.view
            .upgrade()
            .is_some_and(|view| view.has_focus(window) && !view.covered(window.mouse_position()))
    }

    fn finish(&self, commit: bool, window: &Window) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let command = if commit && view.has_focus(window) {
            match (&*self.request, &self.editor) {
                (
                    Picker::Select {
                        id,
                        options,
                        multiple,
                        ..
                    },
                    Editor::Select(state),
                ) => {
                    let selected = state.answer(options, *multiple);
                    Command::Select { id: *id, selected }
                }
                (Picker::Color { id, .. }, Editor::Color(state)) => Command::Color {
                    id: *id,
                    rgb: Some(state.rgb.get()),
                },
                _ => unreachable!(),
            }
        } else {
            cancel(&self.request)
        };
        view.surface.answer_picker(&self.request, command);
    }

    pub(super) fn key(&self, stroke: &Keystroke, window: &mut Window) {
        match stroke.key.as_str() {
            "escape" => self.finish(false, window),
            "enter" => self.finish(true, window),
            _ => match (&*self.request, &self.editor) {
                (
                    Picker::Select {
                        options, multiple, ..
                    },
                    Editor::Select(state),
                ) => {
                    if state.key(stroke, options, *multiple) {
                        self.finish(true, window);
                    }
                }
                (_, Editor::Color(state)) => state.key(stroke),
                _ => unreachable!(),
            },
        }
        window.refresh();
    }

    fn actions(self: &Rc<Self>, t: Theme) -> impl IntoElement {
        let action = |label: &'static str, commit| {
            let popup = self.clone();
            row()
                .id(if commit {
                    "servo-confirm"
                } else {
                    "servo-cancel"
                })
                .role(Role::Button)
                .aria_label(label)
                .justify_center()
                .h(px(27. * t.ui_scale()))
                .px(px(10.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(commit, |d| d.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .active(|s| s.bg(t.c("border-default")))
                .on_click(move |_, window, cx| {
                    if popup.accepts_pointer(window) {
                        popup.finish(commit, window);
                        cx.stop_propagation();
                    }
                })
                .child(label)
        };
        row()
            .justify_end()
            .gap(px(5.))
            .h(px(36. * t.ui_scale()))
            .flex_none()
            .child(action(t.tr("Cancel", "取消"), false))
            .child(action(t.tr("Apply", "确定"), true))
    }

    fn render(self: &Rc<Self>, bounds: Bounds<Pixels>, t: Theme) -> AnyElement {
        let outside = self.clone();
        let mut panel = col()
            .id("servo-picker")
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .occlude()
            .overflow_hidden()
            .p(px(5. * t.ui_scale()))
            .rounded(px(9.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .shadow(dialog_shadow(t))
            .text_size(px(t.ui))
            .text_color(t.c("text-primary"))
            .on_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(move |_, window, _| outside.finish(false, window))
            .on_scroll(|_, _, cx| cx.stop_propagation());
        match (&*self.request, &self.editor) {
            (
                Picker::Select {
                    options, multiple, ..
                },
                Editor::Select(state),
            ) => {
                panel = panel
                    .role(Role::ListBox)
                    .aria_label(t.tr("Select options", "选择选项"))
                    .child(state.list(self, options.len(), t))
                    .when(*multiple, |d| d.child(self.actions(t)));
            }
            (_, Editor::Color(state)) => {
                panel = panel
                    .role(Role::Dialog)
                    .aria_label(t.tr("Choose a color", "选择颜色"))
                    .child(state.controls(self, t))
                    .child(self.actions(t));
            }
            _ => unreachable!(),
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(panel)
            .into_any_element()
    }
}
