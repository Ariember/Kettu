//! Shared disclosure & chevron animations for all collapsible UI regions.
//!
//! - Never animates on initial mount or virtualized list scroll.
//! - Reverses smoothly mid-flight without jumps.
//! - Clips a full-width child at its natural height throughout the transition.
//! - Respects `Theme::reduce_motion`.

use crate::shell::glide::bezier;
use crate::ui::{Theme, icon};
use gpui::{
    AnyElement, App, ElementId, Hsla, IntoElement, Pixels, RenderOnce, Transformation, Window, div,
    percentage, prelude::*, px,
};
use std::{borrow::BorrowMut, cell::Cell, time::Instant};

#[derive(Clone, Copy)]
enum Motion {
    Chevron,
    Disclosure,
    SidebarFold,
}

impl Motion {
    fn progress(self, open: bool, ms: f32) -> (f32, f32, bool) {
        let quint = [0.22, 1., 0.36, 1.];
        let (duration, fade, curve) = match self {
            Self::SidebarFold => (320., 180., [0.32, 0.72, 0., 1.]),
            Self::Chevron => (200., 200., quint),
            Self::Disclosure if open => (200., 156., quint),
            Self::Disclosure => (170., 144.5, quint),
        };
        (
            bezier(ms / duration, curve),
            bezier(ms / fade, [0.25, 0.1, 0.25, 1.]),
            ms < duration,
        )
    }
}

#[derive(Clone, Copy)]
struct RevealState {
    open: bool,
    from: f32,
    opacity: f32,
    start: Option<Instant>,
}

impl RevealState {
    fn new(open: bool) -> Self {
        let v = if open { 1. } else { 0. };
        Self {
            open,
            from: v,
            opacity: v,
            start: None,
        }
    }

    fn sample(&self, now: Instant, motion: Motion) -> (f32, f32, bool) {
        let Some(start) = self.start else {
            let v = if self.open { 1. } else { 0. };
            return (v, v, false);
        };
        let ms = now.saturating_duration_since(start).as_secs_f32() * 1000.;
        let (pos, alpha, moving) = motion.progress(self.open, ms);
        let end = if self.open { 1. } else { 0. };
        (
            (self.from + (end - self.from) * pos).clamp(0., 1.),
            (self.opacity + (end - self.opacity) * alpha).clamp(0., 1.),
            moving,
        )
    }

    fn advance(
        &mut self,
        open: bool,
        reduced: bool,
        now: Instant,
        motion: Motion,
    ) -> (f32, f32, bool) {
        if reduced {
            *self = Self::new(open);
            let v = if open { 1. } else { 0. };
            return (v, v, false);
        }
        if open != self.open {
            let (cur_p, cur_a, _) = self.sample(now, motion);
            self.open = open;
            self.from = cur_p;
            self.opacity = cur_a;
            self.start = Some(now);
        }
        let (p, a, moving) = self.sample(now, motion);
        if !moving {
            self.from = if open { 1. } else { 0. };
            self.opacity = self.from;
            self.start = None;
        }
        (p, a, moving)
    }
}

#[derive(IntoElement)]
struct AnimatedChevron {
    id: ElementId,
    open: bool,
    size: f32,
    color: Hsla,
    t: Theme,
    down_up: bool,
}

impl RenderOnce for AnimatedChevron {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state((self.id, "disclosure-chevron"), cx, |_, _| {
            Cell::new(RevealState::new(self.open))
        });
        let mut s = state.read(cx).get();
        let (progress, _, moving) = s.advance(
            self.open,
            self.t.reduce_motion,
            Instant::now(),
            Motion::Chevron,
        );
        state.read(cx).set(s);
        if moving {
            window.request_animation_frame();
        }
        let (glyph, turn) = if self.down_up {
            ("ArrowDown01Icon", progress * 0.5)
        } else {
            ("ArrowRight01Icon", progress * 0.25)
        };
        icon(glyph, self.size, self.color)
            .with_transformation(Transformation::rotate(percentage(turn)))
    }
}

/// Rotating right-to-down chevron (`0°` collapsed, `90°` expanded).
pub(crate) fn chevron(
    id: impl Into<ElementId>,
    open: bool,
    size: f32,
    color: Hsla,
    t: Theme,
) -> AnyElement {
    AnimatedChevron {
        id: id.into(),
        open,
        size,
        color,
        t,
        down_up: false,
    }
    .into_any_element()
}

/// Rotating down-to-up chevron (`0°` collapsed, `180°` expanded).
pub(crate) fn chevron_down_up(
    id: impl Into<ElementId>,
    open: bool,
    size: f32,
    color: Hsla,
    t: Theme,
) -> AnyElement {
    AnimatedChevron {
        id: id.into(),
        open,
        size,
        color,
        t,
        down_up: true,
    }
    .into_any_element()
}

struct DisclosureState {
    motion: Cell<RevealState>,
    height: Cell<Option<Pixels>>,
}

fn disclosure_body<C: BorrowMut<App>>(
    id: ElementId,
    kind: Motion,
    open: bool,
    t: Theme,
    window: &mut Window,
    cx: &mut C,
    build: impl FnOnce(&mut Window, &mut C) -> Option<AnyElement>,
) -> Option<AnyElement> {
    let state = window.use_keyed_state(id, cx.borrow_mut(), |_, _| DisclosureState {
        motion: Cell::new(RevealState::new(open)),
        height: Cell::new(None),
    });
    let body = state.read(cx.borrow_mut());
    let mut motion = body.motion.get();
    let (progress, opacity, moving) = motion.advance(open, t.reduce_motion, Instant::now(), kind);
    body.motion.set(motion);
    if !moving {
        body.height.set(None);
        return if open { build(window, cx) } else { None };
    }
    window.request_animation_frame();

    // GPUI takes the layout engine out of the window while measuring. Let it
    // lay out the child normally and use its prepaint bounds on the next frame.
    // The first frame starts at zero on open and at natural height on close.
    let height = match body.height.get() {
        Some(height) => Some((height * progress).round()),
        None if open => Some(px(0.)),
        None => None,
    };
    let content = build(window, cx)?;
    Some(
        div()
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .when_some(height, |frame, height| frame.h(height))
            .child(
                div()
                    .w_full()
                    .when(matches!(kind, Motion::Disclosure), |d| {
                        d.top(px(-4. * (1. - progress)))
                    })
                    .opacity(opacity)
                    .child(content),
            )
            .on_children_prepainted(move |bounds, _, cx| {
                state.read(cx).height.set(Some(bounds[0].size.height));
            })
            .when(!open, |frame| {
                frame.child(div().absolute().inset_0().occlude())
            })
            .into_any_element(),
    )
}

/// Evaluates disclosure motion and lazily builds content only when visible
/// (either open or animating closed). Returns `None` when settled closed.
pub(crate) fn disclosure_opt<C: BorrowMut<App>>(
    id: impl Into<ElementId>,
    open: bool,
    t: Theme,
    window: &mut Window,
    cx: &mut C,
    build: impl FnOnce(&mut Window, &mut C) -> AnyElement,
) -> Option<AnyElement> {
    disclosure_body(
        (id.into(), "disclosure-body").into(),
        Motion::Disclosure,
        open,
        t,
        window,
        cx,
        |window, cx| Some(build(window, cx)),
    )
}

/// Sidebar lists keep their first row stationary while their frame folds.
pub(crate) fn sidebar_fold<C: BorrowMut<App>>(
    id: impl Into<ElementId>,
    open: bool,
    t: Theme,
    window: &mut Window,
    cx: &mut C,
    build: impl FnOnce(&mut Window, &mut C) -> AnyElement,
) -> Option<AnyElement> {
    disclosure_body(
        (id.into(), "sidebar-fold").into(),
        Motion::SidebarFold,
        open,
        t,
        window,
        cx,
        |window, cx| Some(build(window, cx)),
    )
}

/// RenderOnce disclosure wrapper for lightweight collapsible blocks when
/// `&mut Window` is not directly in scope at the call site.
#[derive(IntoElement)]
struct DisclosureBox {
    id: ElementId,
    open: bool,
    t: Theme,
    child: Option<AnyElement>,
}

impl RenderOnce for DisclosureBox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        disclosure_body(
            (self.id, "disclosure-box").into(),
            Motion::Disclosure,
            self.open,
            self.t,
            window,
            cx,
            |_, _| self.child,
        )
        .unwrap_or_else(|| div().into_any_element())
    }
}

/// Animates open of an element that is only built while `open` is true (e.g.
/// when `&mut Window` is unavailable and closing cannot rebuild the child).
pub(crate) fn disclosure_enter(
    id: impl Into<ElementId>,
    open: bool,
    t: Theme,
    child: Option<AnyElement>,
) -> AnyElement {
    DisclosureBox {
        id: id.into(),
        open,
        t,
        child,
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reveal_state_snaps_on_mount_animates_both_ways_and_reverses_cleanly() {
        let mut now = Instant::now();
        let mut st = RevealState::new(false);
        let (p, a, moving) = st.advance(false, false, now, Motion::Disclosure);
        assert_eq!((p, a, moving), (0., 0., false));

        // Open starts smoothly from 0.
        let (p0, _, moving0) = st.advance(true, false, now, Motion::Disclosure);
        assert!(moving0 && p0 == 0.);
        now += Duration::from_millis(60);
        let (p_mid, a_mid, moving_mid) = st.advance(true, false, now, Motion::Disclosure);
        assert!(moving_mid && p_mid > 0. && p_mid < 1. && a_mid > 0. && a_mid <= 1.);

        // Mid-flight close reverses from current progress without jumping.
        let (p_rev, _, moving_rev) = st.advance(false, false, now, Motion::Disclosure);
        assert!(moving_rev && (p_rev - p_mid).abs() < 1e-4);

        now += Duration::from_millis(200);
        let (p_end, a_end, moving_end) = st.advance(false, false, now, Motion::Disclosure);
        assert_eq!((p_end, a_end, moving_end), (0., 0., false));
    }

    #[test]
    fn reveal_state_respects_reduced_motion() {
        let now = Instant::now();
        let mut st = RevealState::new(false);
        assert_eq!(
            st.advance(true, true, now, Motion::Disclosure),
            (1., 1., false)
        );
        assert_eq!(
            st.advance(false, true, now, Motion::Disclosure),
            (0., 0., false)
        );
    }

    #[test]
    fn sidebar_fold_finishes_fading_before_height_and_reverses_from_current_bounds() {
        let mut state = RevealState::new(false);
        let start = Instant::now();
        let mut frame = |open, ms| {
            state.advance(
                open,
                false,
                start + Duration::from_millis(ms),
                Motion::SidebarFold,
            )
        };
        assert_eq!(frame(true, 0), (0., 0., true));
        let mid = frame(true, 180);
        assert!(mid.0 > 0. && mid.0 < 1. && mid.1 == 1. && mid.2);
        assert_eq!(frame(false, 180), mid);
        assert_eq!(frame(false, 360).1, 0.);
        assert_eq!(frame(false, 500), (0., 0., false));
    }
}
