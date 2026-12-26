use gpui::{
    Context, CursorStyle, Div, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Role,
    Stateful, div, prelude::*, px,
};

use crate::{
    Workbench,
    ui::{row, test_target},
};

#[derive(Default)]
pub(super) struct State {
    pub(super) height: Option<f32>,
    grab: Option<Grab>,
    frame_pending: bool,
}

impl State {
    pub(super) fn cancel_drag(&mut self) {
        self.grab = None;
    }
}

struct Grab {
    y: f32,
    height: f32,
    limits: Limits,
    moved: bool,
}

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
    fn drag(&mut self, y: f32) -> Option<Option<f32>> {
        let up = self.y - y;
        if !self.moved && up.abs() < 1. {
            return None;
        }
        self.moved = true;
        Some(self.limits.fixed(self.height + up))
    }
}

impl Workbench {
    fn set_editor_height(&mut self, height: Option<f32>, cx: &mut Context<Self>) {
        if self.composer.resize.height != height {
            self.composer.resize.height = height;
            cx.notify();
        }
    }

    // A splitter needs the first mouse move and the final release position.
    // GPUI's drag-and-drop path waits for a threshold, then refreshes the whole
    // window on every move to position a drag image, even at a size limit.
    pub(crate) fn track_editor_resize(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let dragging = self.composer.resize.grab.is_some();
        gpui::canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if dragging {
                    window.set_window_cursor_style(CursorStyle::ResizeRow);
                }
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture
                        || view.read(cx).composer.resize.grab.is_none()
                    {
                        return;
                    }
                    view.update(cx, |this, cx| {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.finish_editor_resize(None, cx);
                            return;
                        }
                        let resize = &mut this.composer.resize;
                        if let Some(grab) = &mut resize.grab
                            && let Some(next) = grab.drag(ev.position.y.as_f32())
                            && next != resize.height
                        {
                            // Keep the latest position available to any intervening paint,
                            // but request just one redraw per display frame.
                            resize.height = next;
                            if !resize.frame_pending {
                                resize.frame_pending = true;
                                cx.on_next_frame(window, |this, _, cx| {
                                    this.composer.resize.frame_pending = false;
                                    if this.composer.resize.grab.is_some() {
                                        cx.notify();
                                    }
                                });
                            }
                        }
                        cx.stop_propagation();
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn finish_editor_resize(&mut self, y: Option<f32>, cx: &mut Context<Self>) {
        if let Some(mut grab) = self.composer.resize.grab.take() {
            if let Some(y) = y
                && let Some(next) = grab.drag(y)
            {
                self.composer.resize.height = next;
            }
            cx.notify();
        }
    }

    pub(super) fn editor_grip(&self, min: f32, max: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let limits = Limits { min, max };
        let dragging = self.composer.resize.grab.is_some();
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
            .opacity(if dragging { 1. } else { 0. })
            .hover(|s| s.opacity(1.))
            .focus_visible(|s| s.opacity(1.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        this.set_editor_height(None, cx);
                        return;
                    }
                    let height = this.composer.input.read(cx).input_bounds().size.height;
                    this.composer.resize.grab = Some(Grab {
                        y: event.position.y.as_f32(),
                        height: height.as_f32().max(min),
                        limits,
                        moved: false,
                    });
                    cx.notify();
                }),
            )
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
                    .bg(t.c(if dragging {
                        "composer-muted"
                    } else {
                        "composer-faint"
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_tracks_the_first_pixel_and_shrinking_to_rest_reenables_growth() {
        let limits = Limits {
            min: 43.4,
            max: 400.,
        };
        let mut grab = Grab {
            y: 500.,
            height: 64.,
            limits,
            moved: false,
        };
        assert_eq!(grab.drag(500.), None);
        assert_eq!(grab.drag(499.), Some(Some(65.)));
        assert_eq!(grab.drag(498.), Some(Some(66.)));
        assert_eq!(grab.drag(497.), Some(Some(67.)));
        assert_eq!(grab.drag(500.), Some(Some(64.)));
        assert_eq!(grab.drag(0.), Some(Some(400.)));
        assert_eq!(grab.drag(521.), Some(None));
    }
}
