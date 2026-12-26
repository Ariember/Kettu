use gpui::{
    Context, CursorStyle, Div, DragMoveEvent, Empty, KeyDownEvent, MouseButton, MouseDownEvent,
    Role, Stateful, div, prelude::*, px,
};

use crate::{
    Workbench,
    ui::{row, test_target},
};

#[derive(Default)]
pub(super) struct State {
    pub(super) height: Option<f32>,
    grab: Option<Grab>,
}

struct Grab {
    y: f32,
    height: f32,
    moved: bool,
}

struct Drag;

#[derive(Clone, Copy)]
struct Limits {
    min: f32,
    max: f32,
}

impl Limits {
    fn fixed(self, wanted: f32) -> Option<f32> {
        let height = wanted.min(self.max).round();
        (height > self.min).then_some(height)
    }
}

impl Grab {
    fn drag(&mut self, y: f32, limits: Limits) -> Option<Option<f32>> {
        let up = self.y - y;
        if !self.moved && up.abs() < 3. {
            return None;
        }
        self.moved = true;
        Some(limits.fixed(self.height + up))
    }
}

impl Workbench {
    fn set_editor_height(&mut self, height: Option<f32>, cx: &mut Context<Self>) {
        if self.composer.resize.height != height {
            self.composer.resize.height = height;
            cx.notify();
        }
    }

    pub(super) fn editor_grip(&self, min: f32, max: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let limits = Limits { min, max };
        test_target(row(), "composer-resize")
            .id("composer-resize")
            .role(Role::Splitter)
            .aria_label(t.tr(
                "Resize message box (Up/Down, double-click or Home to reset)",
                "调整输入框高度（上下方向键，双击或 Home 重置）",
            ))
            .when_some(self.composer.resize.height, |d, height| {
                d.aria_value(height.min(max).round().to_string())
            })
            .absolute()
            .top(px(-4.))
            .left(px(10.))
            .right(px(10.))
            .h(px(18.))
            .justify_center()
            .cursor(CursorStyle::ResizeRow)
            .focusable()
            .tab_stop(true)
            .opacity(0.)
            .hover(|s| s.opacity(1.))
            .focus_visible(|s| s.opacity(1.))
            .drag_over::<Drag>(|s, _, _, _| s.opacity(1.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let height = this.composer.input.read(cx).input_bounds().size.height;
                    this.composer.resize.grab = Some(Grab {
                        y: event.position.y.as_f32(),
                        height: height.as_f32().max(min),
                        moved: false,
                    });
                    window.prevent_default();
                }),
            )
            .on_drag(Drag, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move::<Drag>(
                cx.listener(move |this, event: &DragMoveEvent<Drag>, _, cx| {
                    if let Some(grab) = &mut this.composer.resize.grab
                        && let Some(next) = grab.drag(event.event.position.y.as_f32(), limits)
                    {
                        this.set_editor_height(next, cx);
                    }
                }),
            )
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.set_editor_height(None, cx);
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let mods = key.modifiers;
                if mods.control || mods.alt || mods.platform || this.composer.is_composing(cx) {
                    return;
                }
                let height = this
                    .composer
                    .input
                    .read(cx)
                    .input_bounds()
                    .size
                    .height
                    .as_f32();
                let step = if mods.shift { 96. } else { 24. };
                let next = match key.key.as_str() {
                    "home" => None,
                    "up" => limits.fixed(height + step),
                    "down" => limits.fixed(height - step),
                    _ => return,
                };
                window.prevent_default();
                cx.stop_propagation();
                this.set_editor_height(next, cx);
            }))
            .child(
                div()
                    .w(px(32.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(t.c("composer-faint"))
                    .drag_over::<Drag>(move |s, _, _, _| s.bg(t.c("composer-muted"))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_starts_at_three_pixels_and_shrinking_to_rest_reenables_growth() {
        let limits = Limits {
            min: 43.4,
            max: 400.,
        };
        let mut grab = Grab {
            y: 500.,
            height: 64.,
            moved: false,
        };
        assert_eq!(grab.drag(498., limits), None);
        assert_eq!(grab.drag(497., limits), Some(Some(67.)));
        assert_eq!(grab.drag(499., limits), Some(Some(65.)));
        assert_eq!(grab.drag(0., limits), Some(Some(400.)));
        assert_eq!(grab.drag(521., limits), Some(None));
    }
}
