//! Locate the actual row, including a descendant inside a tall project or pinned group.
use super::{ROW_RADIUS, Theme, Workbench};
use crate::shell::glide::bezier;
use gpui::{Bounds, Context, IntoElement, Pixels, ScrollHandle, Styled, canvas, px, quad};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

const FOLD: Duration = Duration::from_millis(320);
const PULSE: Duration = Duration::from_millis(950);
const STILL: Duration = Duration::from_millis(750);

#[derive(Default)]
pub(super) struct Reveal {
    index: usize,
    start: Option<Instant>,
    scroll: Rc<Cell<Scroll>>,
    expiry: Option<gpui::Task<()>>,
}

#[derive(Clone, Copy, Default)]
enum Scroll {
    #[default]
    Pending,
    Moving {
        from: Pixels,
        to: Pixels,
        last: Pixels,
    },
    Done,
}

fn center(
    row: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    current: Pixels,
    max: Pixels,
) -> Option<Pixels> {
    if viewport.size.height <= px(0.)
        || (row.top() >= viewport.top() + px(8.) && row.bottom() <= viewport.bottom() - px(8.))
    {
        return None;
    }
    let target = (current + viewport.center().y - row.center().y).clamp(-max, px(0.));
    ((target - current).abs() >= px(1.)).then_some(target)
}

fn pulse(progress: f32) -> f32 {
    let ease = |x| bezier(x, [0.22, 1., 0.36, 1.]);
    if progress < 0.18 {
        ease(progress / 0.18)
    } else if progress < 0.42 {
        1. - 0.1 * ease((progress - 0.18) / 0.24)
    } else {
        0.9 * (1. - ease((progress - 0.42) / 0.58))
    }
}

impl Reveal {
    pub(super) fn start(
        &mut self,
        index: usize,
        unfolding: bool,
        reduced: bool,
        cx: &mut Context<Workbench>,
    ) {
        self.index = index;
        self.start = Some(
            Instant::now()
                + if unfolding && !reduced {
                    FOLD
                } else {
                    Duration::ZERO
                },
        );
        self.scroll.set(Scroll::Pending);
        // A still highlight only needs one invalidation, when the tint expires.
        self.expiry = reduced.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STILL).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    pub(super) fn layer(
        &self,
        index: usize,
        handle: &ScrollHandle,
        t: Theme,
    ) -> Option<impl IntoElement + use<>> {
        let start = self.start?;
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(start);
        if index != self.index || elapsed >= if t.reduce_motion { STILL } else { PULSE } {
            return None;
        }
        let scroll = self.scroll.clone();
        let handle = handle.clone();
        let radius = px(crate::settings::themes::radius(
            "sidebar-item-radius",
            ROW_RADIUS,
        ));
        Some(
            canvas(
                move |bounds, window, _| {
                    if !t.reduce_motion {
                        window.request_animation_frame();
                        if now < start {
                            return 0.;
                        }
                    }
                    let mut offset = handle.offset();
                    let (from, to) = match scroll.get() {
                        Scroll::Pending => {
                            let target =
                                center(bounds, handle.bounds(), offset.y, handle.max_offset().y);
                            (offset.y, target.unwrap_or(offset.y))
                        }
                        // Stop following a programmed scroll once the user takes over.
                        Scroll::Moving { from, to, last } if (last - offset.y).abs() < px(1.) => {
                            (from, to)
                        }
                        _ => (offset.y, offset.y),
                    };
                    if from != to {
                        let p = if t.reduce_motion {
                            1.
                        } else {
                            bezier(
                                elapsed.as_secs_f32() / FOLD.as_secs_f32(),
                                [0.22, 1., 0.36, 1.],
                            )
                        };
                        offset.y = from + (to - from) * p;
                        handle.set_offset(offset);
                        scroll.set(if p == 1. {
                            Scroll::Done
                        } else {
                            Scroll::Moving {
                                from,
                                to,
                                last: offset.y,
                            }
                        });
                        if t.reduce_motion {
                            window.request_animation_frame();
                        }
                    } else {
                        scroll.set(Scroll::Done);
                    }
                    if t.reduce_motion {
                        0.85
                    } else {
                        pulse(elapsed.as_secs_f32() / PULSE.as_secs_f32())
                    }
                },
                move |bounds, opacity, window, _| {
                    if opacity > 0. {
                        window.paint_quad(quad(
                            bounds,
                            radius,
                            t.c("shell-accent-soft").opacity(opacity),
                            px(1.),
                            t.c("shell-accent").opacity(0.42 * opacity),
                            Default::default(),
                        ));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn center_only_rows_outside_the_safe_margin_and_clamp_to_the_list() {
        let rect = |y, height| Bounds::new(point(px(0.), px(y)), size(px(220.), px(height)));
        let viewport = rect(120., 200.);
        let at = |top| center(rect(top, 30.), viewport, px(-80.), px(400.));
        assert_eq!(at(128.), None);
        assert_eq!(at(282.), None);
        assert_eq!(at(286.), Some(px(-161.)));
        assert_eq!(at(-40.), Some(px(0.)));
        assert_eq!(at(920.), Some(px(-400.)));
    }

    #[test]
    fn highlight_matches_the_sidebar_reveal_keyframes() {
        for (p, expected) in [(0., 0.), (0.18, 1.), (0.42, 0.9), (1., 0.)] {
            assert!((pulse(p) - expected).abs() < 0.001);
        }
    }
}
