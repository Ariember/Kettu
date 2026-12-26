//! Resize handles for the conversation column and the floating board.
use super::{ColumnEdge, Layout, MIN_COLUMN, Workbench};
use crate::ui::{Theme, motion::Tween, test_target};
use gpui::{
    Bounds, Context, CursorStyle, DragMoveEvent, Empty, FocusHandle, KeyDownEvent, MouseButton,
    MouseDownEvent, Orientation, Pixels, Role, Task, Window, canvas, div, fill, linear_color_stop,
    linear_gradient, point, prelude::*, px, size,
};
use gpui_component::tooltip::Tooltip;
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Grip {
    focus: Option<FocusHandle>,
    hovered: bool,
    pending: Option<Task<()>>,
}

#[derive(Clone, Copy)]
enum Handle {
    Column(bool),
    Board,
}

impl Layout {
    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn board_grip_focus(&self) -> Option<&FocusHandle> {
        self.board_grip.focus.as_ref()
    }

    fn grip(&mut self, handle: Handle) -> &mut Grip {
        match handle {
            Handle::Column(right) => &mut self.grips[usize::from(right)],
            Handle::Board => &mut self.board_grip,
        }
    }

    pub(crate) fn holding_left_grip(&self, window: &Window) -> bool {
        matches!(self.grab, Some((false, ..)))
            || self.grips[0]
                .focus
                .as_ref()
                .is_some_and(|f| f.is_focused(window) && window.last_input_was_keyboard())
    }
}

impl Workbench {
    fn hover_grip(&mut self, handle: Handle, over: bool, cx: &mut Context<Self>) {
        let delay = !self.theme.reduce_motion
            && self.layout.grab.is_none()
            && self.layout.board_drag.is_none();
        let grip = self.layout.grip(handle);
        grip.pending = None;
        if over && delay {
            // Ignore pointers just crossing the margin on their way to a control.
            grip.pending = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(90))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    this.layout.grip(handle).hovered = true;
                    cx.notify();
                });
            }));
        } else if grip.hovered != over {
            grip.hovered = over;
            cx.notify();
        }
    }

    pub(crate) fn attach_board_grip(
        &mut self,
        target: gpui::Stateful<gpui::Div>,
        dragging: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        self.attach_grip(target, Handle::Board, dragging, cx)
    }

    fn attach_grip(
        &mut self,
        target: gpui::Stateful<gpui::Div>,
        handle: Handle,
        dragging: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let grip = self.layout.grip(handle);
        let focus = grip.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        target
            .track_focus(&focus)
            .tab_stop(true)
            .on_hover(cx.listener(move |this, &over: &bool, _, cx| {
                this.hover_grip(handle, over, cx);
            }))
            .child(indicator(handle, focus, grip.hovered, dragging, self.theme))
    }

    pub(crate) fn column_edge(
        &mut self,
        right: bool,
        width: f32,
        available: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let edge = ColumnEdge { right, available };
        let id = if right { "column-right" } else { "column-left" };
        let dragging = self.layout.grab.is_some_and(|(side, ..)| side == right);
        // The 10px hit area is centered 20px inside the 32px margin.
        let inset = px((available - width) * 0.5 + 15.);
        let hint = if self.settings.conversation_width == 2 {
            t.tr(
                "Drag to resize. Double-click to reset to Wide width.",
                "拖动调整宽度，双击恢复宽版宽度",
            )
        } else {
            t.tr(
                "Drag to resize. Double-click to reset to Standard width.",
                "拖动调整宽度，双击恢复标准宽度",
            )
        };
        let target = test_target(div(), id)
            .id(id)
            .role(Role::Splitter)
            .aria_orientation(Orientation::Vertical)
            .aria_label(t.tr("Resize the content width", "调整内容宽度"))
            .aria_numeric_value(width.into())
            .aria_min_numeric_value(MIN_COLUMN.min(available).into())
            .aria_max_numeric_value(available.into())
            .aria_numeric_value_step(48.)
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(10.))
            .when(right, |d| d.right(inset))
            .when(!right, |d| d.left(inset))
            .cursor(CursorStyle::ResizeColumn)
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.layout.grips[usize::from(right)].hovered {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.layout.grab = Some((right, event.position.x.as_f32(), width));
                    window.prevent_default();
                    cx.notify();
                }),
            )
            .on_drag(edge, |_, _, _, cx| cx.new(|_| Empty))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.layout.thread_width = None;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.control
                    || modifiers.platform
                    || modifiers.alt
                    || this.composer.is_composing(cx)
                {
                    return;
                }
                this.layout.thread_width = match event.keystroke.key.as_str() {
                    "home" => None,
                    key @ ("left" | "right") => {
                        Some(edge.step(width, key == "right", event.keystroke.modifiers.shift))
                    }
                    _ => return,
                };
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }));
        self.attach_grip(target, Handle::Column(right), dragging, cx)
    }

    pub(crate) fn finish_column_resize(&mut self, cx: &mut Context<Self>) {
        if self.layout.grab.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn drag_column(
        &mut self,
        event: &DragMoveEvent<ColumnEdge>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, x, start)) = self.layout.grab {
            cx.set_active_drag_cursor_style(CursorStyle::ResizeColumn, window);
            let width = event
                .drag(cx)
                .drag(start, event.event.position.x.as_f32() - x);
            self.layout.thread_width = Some(width);
            // The pill follows vertical movement even at the width limits.
            cx.notify();
        }
    }
}

fn grip_offset(pointer: f32, height: f32) -> f32 {
    let limit = (height * 0.5 - 36.).max(0.);
    (pointer - height * 0.5).clamp(-limit, limit).round()
}

#[derive(Clone, Copy)]
struct Indicator {
    opacity: Tween<2>,
    scale: Tween<2>,
    ink: Tween<4>,
    offset: f32,
}

impl Indicator {
    fn hidden(now: Instant, t: Theme) -> Self {
        let c = t.c("thread-faint").to_rgb();
        Self {
            opacity: Tween::new([0., 0.], now),
            scale: Tween::new([3., 24.], now),
            ink: Tween::new([c.r, c.g, c.b, c.a], now),
            offset: 0.,
        }
    }
}

fn indicator(
    handle: Handle,
    focus: FocusHandle,
    hovered: bool,
    dragging: bool,
    t: Theme,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, cx| {
            let keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
            let board = matches!(handle, Handle::Board);
            let hovered = hovered && bounds.contains(&window.mouse_position());
            let now = Instant::now();
            let state = window.use_keyed_state("grip-motion", cx, |_, _| {
                Cell::new(Indicator::hidden(now, t))
            });
            let mut motion = state.read(cx).get();
            let height = bounds.size.height;
            let (alpha, scale) = if dragging {
                ([if board { 0. } else { 1. }, 0.9], [4., 43.2])
            } else if hovered || keyboard {
                (if board { [0., 0.5] } else { [0.65, 0.55] }, [3., 40.])
            } else {
                ([0., 0.], [3., 24.])
            };
            if board || (keyboard && !dragging) {
                motion.offset = 0.;
            } else if hovered || dragging {
                motion.offset = grip_offset(
                    (window.mouse_position().y - bounds.top()).as_f32(),
                    height.as_f32(),
                );
            }
            let ([line, pill], fading) =
                motion
                    .opacity
                    .sample(alpha, now, 200., [0.2, 0.8, 0.2, 1.], t.reduce_motion);
            let ([w, h], growing) =
                motion
                    .scale
                    .sample(scale, now, 240., [0.22, 1., 0.36, 1.], t.reduce_motion);
            let color = t
                .c(if dragging {
                    "thread-muted"
                } else {
                    "thread-faint"
                })
                .to_rgb();
            let ([r, g, b, a], tinting) = motion.ink.sample(
                [color.r, color.g, color.b, color.a],
                now,
                150.,
                [0.2, 0.8, 0.2, 1.],
                t.reduce_motion,
            );
            state.read(cx).set(motion);
            if fading || growing || tinting {
                window.request_animation_frame();
            }
            if pill <= 0. || height <= px(0.) {
                return;
            }
            let mut center = bounds.center();
            if board {
                center.x = bounds.right() - px(5.5);
            } else {
                let hair = px(1. / window.scale_factor());
                let x = center.x - hair * 0.5;
                let end = px(20.).min(height * 0.5);
                let ink = t.c("border-strong").opacity(line);
                for (y, angle) in [(bounds.top(), 0.), (bounds.bottom() - end, 180.)] {
                    window.paint_quad(fill(
                        Bounds::new(point(x, y), size(hair, end)),
                        linear_gradient(
                            angle,
                            linear_color_stop(ink, 0.),
                            linear_color_stop(ink.opacity(0.), 1.),
                        ),
                    ));
                }
                window.paint_quad(fill(
                    Bounds::new(point(x, bounds.top() + end), size(hair, height - end * 2.)),
                    ink,
                ));
            }
            let size = size(px(w), px(h).min(height));
            let origin = point(
                center.x - size.width * 0.5,
                center.y + px(motion.offset) - size.height * 0.5,
            );
            let rect = Bounds::new(origin, size);
            #[cfg(feature = "visual-tests")]
            crate::visual_tests::record_target(
                if board {
                    "board-grip-pill"
                } else {
                    "column-grip-pill"
                },
                rect,
            );
            window.paint_quad(
                fill(
                    rect,
                    gpui::Rgba {
                        r,
                        g,
                        b,
                        a: a * pill,
                    },
                )
                .corner_radii(px(2.)),
            );
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_stays_sixteen_pixels_from_both_ends_and_centers_in_short_views() {
        assert_eq!(grip_offset(-2., 320.), -124.);
        assert_eq!(grip_offset(168.2, 320.), 8.);
        assert_eq!(grip_offset(339., 320.), 124.);
        assert_eq!(grip_offset(0., 58.), 0.);
    }
}
