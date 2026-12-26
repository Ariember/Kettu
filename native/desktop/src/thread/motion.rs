//! Motion for virtual rows. Keep the original layout and ListState anchor.
use crate::{shell::glide::bezier, ui::motion::Tween};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window, div, point, prelude::*, px,
};
use std::{cell::Cell, time::Instant};

pub(super) fn rail_pulse(index: usize, color: gpui::Hsla) -> AnyElement {
    use gpui::{Animation, AnimationExt as _, canvas, fill, size};
    let element = div().absolute().left(px(-1.)).top(px(6.)).size(px(18.));
    element
        .with_animation(
            ("tool-pulse", index),
            Animation::new(std::time::Duration::from_millis(1600))
                .repeat_synced()
                .with_steps(32),
            move |el, p| {
                let (diameter, alpha) = if p < 0.25 {
                    (10. + 5.2 * p / 0.25, 0.4 - 0.24 * p / 0.25)
                } else if p < 0.55 {
                    let q = (p - 0.25) / 0.3;
                    (15.2 + 2.2 * q, 0.16 - 0.12 * q)
                } else {
                    let q = (p - 0.55) / 0.45;
                    (17.4 + 0.6 * q, 0.04 * (1. - q))
                };
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let radius = px(diameter / 2.);
                            let origin = bounds.center() - point(radius, radius);
                            let dot = Bounds::new(origin, size(px(diameter), px(diameter)));
                            window.paint_quad(fill(dot, color.opacity(alpha)).corner_radii(radius));
                        },
                    )
                    .size_full(),
                )
            },
        )
        .into_any_element()
}

pub(super) enum Entrance {
    Session(Option<Instant>),
    Tools {
        first: usize,
        last: usize,
        start: Instant,
    },
}

pub(super) struct Frame {
    range: Option<(usize, usize)>,
    ms: f32,
}

impl Entrance {
    pub(super) fn tools(first: usize, last: usize) -> Self {
        Self::Tools {
            first,
            last,
            start: Instant::now(),
        }
    }

    pub(super) fn frame(
        active: &mut Option<Self>,
        reduced: bool,
        window: &Window,
    ) -> Option<Frame> {
        let now = Instant::now();
        let (range, start, duration) = match active.as_mut()? {
            Self::Session(start) => (None, *start.get_or_insert(now), 160.),
            Self::Tools { first, last, start } => {
                (Some((*first, *last)), *start, 320. + delay(*last - *first))
            }
        };
        let ms = now.saturating_duration_since(start).as_secs_f32() * 1000.;
        if reduced || ms >= duration {
            *active = None;
            return None;
        }
        window.request_animation_frame();
        Some(Frame { range, ms })
    }
}

fn delay(index: usize) -> f32 {
    index.min(8) as f32 * 20.
}

impl Frame {
    fn values(&self, index: usize) -> Option<(f32, f32)> {
        let (time, distance, fade) = match self.range {
            Some((first, last)) if (first..=last).contains(&index) => {
                ((self.ms - delay(index - first)) / 320., 4., 1.)
            }
            Some(_) => return None,
            None => (self.ms / 160., 3., 0.15),
        };
        let remaining = 1. - bezier(time, [0.22, 1., 0.36, 1.]);
        Some((distance * remaining, 1. - fade * remaining))
    }

    pub(super) fn row(&self, index: usize, child: AnyElement) -> AnyElement {
        let Some((dy, alpha)) = self.values(index) else {
            return child;
        };
        if alpha >= 1. {
            return child;
        }
        Rise {
            offset: point(px(0.), px(dy)),
            child: div()
                .w_full()
                .min_w_0()
                .opacity(alpha)
                .child(child)
                .into_any_element(),
        }
        .into_any_element()
    }
}

pub(super) fn jump(
    pill: impl IntoElement + 'static,
    reduced: bool,
    ended: bool,
    failed: bool,
) -> AnyElement {
    use gpui::{Animation, AnimationExt as _};
    if reduced {
        return pill.into_any_element();
    }
    let mut child = pill.into_any_element();
    if ended {
        let delay = if failed { 340 } else { 600 };
        child = Rise {
            offset: Default::default(),
            child,
        }
        .with_animation(
            ("jump-result", u64::from(failed)),
            Animation::new(std::time::Duration::from_millis(delay + 420)),
            move |mut el, p| {
                let elapsed = p * (delay + 420) as f32 - delay as f32;
                el.offset = jump_offset(elapsed / 420., failed);
                el
            },
        )
        .into_any_element();
    }
    Rise {
        offset: Default::default(),
        child,
    }
    .with_animation(
        "jump-rise",
        Animation::new(std::time::Duration::from_millis(200)),
        |mut el, p| {
            let progress = bezier(p, [0.2, 0.8, 0.2, 1.]);
            el.offset.y = px((1. - progress) * 34.);
            el.child = div().opacity(progress).child(el.child).into_any_element();
            el
        },
    )
    .into_any_element()
}

fn jump_offset(progress: f32, failed: bool) -> gpui::Point<Pixels> {
    if progress <= 0. || progress >= 1. {
        return Default::default();
    }
    if !failed {
        let p = if progress < 0.45 {
            progress / 0.45
        } else {
            (1. - progress) / 0.55
        };
        return point(px(0.), px(2.5 * bezier(p, [0.3, 0., 0.3, 1.])));
    }
    let stops = [0., -3., 3., -2., 2., 0.];
    let step = progress * 5.;
    let i = (step as usize).min(4);
    let p = bezier(step - i as f32, [0.36, 0.07, 0.19, 0.97]);
    point(px(stops[i] + (stops[i + 1] - stops[i]) * p), px(0.))
}

// Translate at prepaint so selection, child hitboxes and text all move together.
struct Rise {
    offset: gpui::Point<Pixels>,
    child: AnyElement,
}

impl Element for Rise {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_element_offset(self.offset, |window| {
            self.child.prepaint(window, cx);
        });
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

struct Hover {
    over: bool,
    fade: Cell<Tween<1>>,
}

pub(super) struct Actions {
    pub(super) opacity: f32,
    state: Entity<Hover>,
    key: u64,
}

impl Actions {
    pub(super) fn new(
        session: usize,
        msg: usize,
        pinned: bool,
        reduced: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let key = ((session as u64) << 32) | msg as u64;
        let now = Instant::now();
        let state = window.use_keyed_state(("msg-actions", key), cx, |_, _| Hover {
            over: false,
            fade: Cell::new(Tween::new([0.], now)),
        });
        let hover = state.read(cx);
        let mut tween = hover.fade.get();
        let ([opacity], moving) = tween.sample(
            [if hover.over || pinned { 1. } else { 0. }],
            now,
            140.,
            [0.25, 0.1, 0.25, 1.],
            reduced || pinned,
        );
        hover.fade.set(tween);
        if moving {
            window.request_animation_frame();
        }
        Self {
            opacity,
            state,
            key,
        }
    }

    pub(super) fn area(self, body: AnyElement) -> AnyElement {
        div()
            .id(("msg-action-area", self.key))
            .w_full()
            .min_w_0()
            .child(body)
            .on_hover(move |&over, _, cx| {
                self.state.update(cx, |state, cx| {
                    if state.over != over {
                        state.over = over;
                        cx.notify();
                    }
                });
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_keeps_text_visible_and_tool_stagger_stays_local() {
        let session = |ms| Frame { range: None, ms }.values(50).unwrap();
        assert_eq!(session(0.), (3., 0.85));
        assert_eq!(session(160.), (0., 1.));
        let tools = Frame {
            range: Some((10, 40)),
            ms: 120.,
        };
        assert!(tools.values(9).is_none());
        assert!(tools.values(41).is_none());
        assert!(tools.values(10).unwrap().1 > tools.values(11).unwrap().1);
        assert_eq!(tools.values(40), Some((4., 0.)));
        assert_eq!(delay(40), 160.);
    }

    #[test]
    fn jump_result_returns_to_rest_without_affecting_layout() {
        for failed in [true, false] {
            assert_eq!(jump_offset(-0.1, failed), point(px(0.), px(0.)));
            assert_eq!(jump_offset(1., failed), point(px(0.), px(0.)));
        }
        assert_eq!(jump_offset(0.45, false), point(px(0.), px(2.5)));
        assert_eq!(jump_offset(0.2, true), point(px(-3.), px(0.)));
        assert_eq!(jump_offset(0.4, true), point(px(3.), px(0.)));
    }
}
