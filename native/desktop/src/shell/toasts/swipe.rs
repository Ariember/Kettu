use super::{SLIDE, bezier};
use crate::Workbench;
use gpui::{
    Bounds, Context, DispatchPhase, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Window, canvas, point, prelude::*, px,
};
use std::{collections::VecDeque, time::Instant};

pub(super) struct Drag {
    pub id: usize,
    start: Point<Pixels>,
    bounds: Bounds<Pixels>,
    horizontal: Option<bool>,
    samples: VecDeque<(Instant, f32)>,
}

#[derive(Clone, Copy)]
pub(super) struct Slide {
    pub id: usize,
    pub start: Instant,
    pub from: Point<Pixels>,
    pub opacity: f32,
    pub to: Point<Pixels>,
    pub bounds: Bounds<Pixels>,
}

impl Slide {
    pub fn sample(self, now: Instant) -> (Point<Pixels>, f32) {
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.;
        let move_by = bezier(ms / 300., SLIDE);
        let alpha = bezier(ms / 240., [0.25, 0.1, 0.25, 1.]);
        let end = if self.to == Point::default() { 1. } else { 0. };
        (
            self.from + (self.to - self.from) * move_by,
            self.opacity + (end - self.opacity) * alpha,
        )
    }
}

impl Drag {
    pub fn new(id: usize, start: Point<Pixels>, bounds: Bounds<Pixels>) -> Self {
        Self {
            id,
            start,
            bounds,
            horizontal: None,
            samples: VecDeque::with_capacity(6),
        }
    }

    fn update(&mut self, position: Point<Pixels>, now: Instant) -> bool {
        let delta = position - self.start;
        let (x, y) = (delta.x.as_f32(), delta.y.as_f32());
        if self.horizontal.is_none() && x.hypot(y) < 6. {
            return false;
        }
        // Only a swipe across or towards the top edge can dismiss a top toast.
        let horizontal = *self.horizontal.get_or_insert(x.abs() > y.abs());
        let distance = if horizontal {
            x
        } else if y > 0. {
            0.6 * y.powf(0.7)
        } else {
            y
        };
        if self.samples.len() == 6 {
            self.samples.pop_front();
        }
        self.samples.push_back((now, distance));
        true
    }

    pub fn position(&self) -> (Point<Pixels>, f32) {
        let value = self.samples.back().map_or(0., |(_, d)| *d);
        let (offset, size) = if self.horizontal == Some(true) {
            (point(px(value), px(0.)), self.bounds.size.width)
        } else {
            (point(px(0.), px(value)), self.bounds.size.height * 2.)
        };
        let opacity = if self.horizontal == Some(true) || value < 0. {
            (1. - value.abs() / (size.as_f32().max(1.) * 1.1)).max(0.25)
        } else {
            1.
        };
        (offset, opacity)
    }

    fn release(self, now: Instant) -> Option<Slide> {
        let horizontal = self.horizontal?;
        let &(begin, first) = self.samples.front()?;
        let &(end, last) = self.samples.back()?;
        let elapsed = end.saturating_duration_since(begin).as_secs_f32() * 1000.;
        let fast = elapsed > 0. && (last - first) * last.signum() > 0.45 * elapsed;
        let dismiss = (horizontal || last < 0.) && (last.abs() > 64. || fast);
        let to = if !dismiss {
            Point::default()
        } else if horizontal {
            point((self.bounds.size.width + px(48.)) * last.signum(), px(0.))
        } else {
            point(px(0.), -self.bounds.size.height - px(48.))
        };
        let (from, opacity) = self.position();
        Some(Slide {
            id: self.id,
            start: now,
            from,
            opacity,
            to,
            bounds: self.bounds,
        })
    }
}

impl Workbench {
    pub(super) fn track_toast_swipe(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moving = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || moving.read(cx).toasts.drag.is_none() {
                        return;
                    }
                    moving.update(cx, |app, cx| {
                        let stack = &mut app.toasts;
                        if event.pressed_button != Some(MouseButton::Left) {
                            stack.drag = None;
                            stack.sync_pause(cx);
                        } else if let Some(drag) = stack.drag.as_mut()
                            && drag.update(event.position, cx.background_executor().now())
                        {
                            stack.request_frame(window, cx);
                            cx.stop_propagation();
                        }
                    });
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.button != MouseButton::Left
                        || view.read(cx).toasts.drag.is_none()
                    {
                        return;
                    }
                    view.update(cx, |app, cx| app.end_toast_swipe(window, cx));
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn end_toast_swipe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.toasts.drag.take() else {
            return;
        };
        self.toasts.sync_pause(cx);
        if let Some(slide) = drag.release(cx.background_executor().now()) {
            if !self.theme.reduce_motion {
                self.toasts.slide = Some(slide);
            }
            if slide.to != Point::default() {
                self.close_toast(slide.id, None, window, cx);
            }
            cx.stop_propagation();
        }
    }
}
