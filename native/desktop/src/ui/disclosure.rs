//! Shared disclosure & chevron animations for all collapsible UI regions.
//!
//! - Never animates on initial mount or virtualized list scroll.
//! - Reverses smoothly mid-flight without jumps.
//! - Measures natural child height inside `request_layout` so there is no
//!   1-frame flash and no reflow of inner content while opening or closing.
//! - Intersects clipping with the parent `ContentMask` so disclosures inside
//!   scroll viewports stay clipped cleanly.
//! - Respects `Theme::reduce_motion`.

use crate::shell::glide::bezier;
use crate::ui::{Theme, icon};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, LayoutId, Length, Overflow, Pixels, RenderOnce, Size,
    Style, Transformation, Window, div, percentage, point, prelude::*, px, relative, size,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

const CHEVRON_MS: f32 = 160.;
const OPEN_MS: f32 = 200.;
const CLOSE_MS: f32 = 170.;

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

    fn sample(&self, now: Instant, open_ms: f32, close_ms: f32) -> (f32, f32, bool) {
        let Some(start) = self.start else {
            let v = if self.open { 1. } else { 0. };
            return (v, v, false);
        };
        let ms = now.saturating_duration_since(start).as_secs_f32() * 1000.;
        let duration = if self.open { open_ms } else { close_ms };
        let fade = if self.open {
            (duration * 0.78).max(110.)
        } else {
            (duration * 0.85).max(100.)
        };
        let pos = bezier(ms / duration, [0.22, 1., 0.36, 1.]);
        let alpha = bezier(ms / fade, [0.25, 0.1, 0.25, 1.]);
        let end = if self.open { 1. } else { 0. };
        (
            (self.from + (end - self.from) * pos).clamp(0., 1.),
            (self.opacity + (end - self.opacity) * alpha).clamp(0., 1.),
            ms < duration,
        )
    }

    fn advance(
        &mut self,
        open: bool,
        reduced: bool,
        now: Instant,
        open_ms: f32,
        close_ms: f32,
    ) -> (f32, f32, bool) {
        if reduced {
            *self = Self::new(open);
            let v = if open { 1. } else { 0. };
            return (v, v, false);
        }
        if open != self.open {
            let (cur_p, cur_a, _) = self.sample(now, open_ms, close_ms);
            self.open = open;
            self.from = cur_p;
            self.opacity = cur_a;
            self.start = Some(now);
        }
        let (p, a, moving) = self.sample(now, open_ms, close_ms);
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
            CHEVRON_MS,
            CHEVRON_MS,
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

struct MeasuredChild {
    element: AnyElement,
    laid_out_width: Option<AvailableSpace>,
    measured: Size<Pixels>,
}

struct DisclosureFrame {
    child: Rc<RefCell<Option<MeasuredChild>>>,
    progress: f32,
    closing: bool,
}

impl DisclosureFrame {
    fn new(child: AnyElement, progress: f32, opacity: f32, closing: bool) -> Self {
        let wrapped = div()
            .w_full()
            .opacity(opacity)
            .child(child)
            .into_any_element();
        Self {
            child: Rc::new(RefCell::new(Some(MeasuredChild {
                element: wrapped,
                laid_out_width: None,
                measured: size(px(0.), px(0.)),
            }))),
            progress: progress.clamp(0., 1.),
            closing,
        }
    }
}

impl Element for DisclosureFrame {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = Length::Auto;
        style.flex_shrink = 0.;
        style.overflow.x = Overflow::Hidden;
        style.overflow.y = Overflow::Hidden;
        let slot = self.child.clone();
        let progress = self.progress;
        let layout_id = window.request_measured_layout(
            style,
            move |known_dimensions, available_space, window, cx| {
                let width_space = known_dimensions
                    .width
                    .map(AvailableSpace::Definite)
                    .unwrap_or(available_space.width);
                let mut guard = slot.borrow_mut();
                let Some(entry) = guard.as_mut() else {
                    return size(px(0.), px(0.));
                };
                if entry.laid_out_width != Some(width_space) {
                    entry.measured = entry.element.layout_as_root(
                        size(width_space, AvailableSpace::MinContent),
                        window,
                        cx,
                    );
                    entry.laid_out_width = Some(width_space);
                }
                let width = known_dimensions.width.unwrap_or(entry.measured.width);
                let height = px((entry.measured.height.as_f32() * progress).round().max(0.));
                size(width, height)
            },
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mut guard = self.child.borrow_mut();
        let Some(entry) = guard.as_mut() else {
            return;
        };
        if entry.laid_out_width.is_none() {
            entry.measured = entry.element.layout_as_root(
                size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::MinContent,
                ),
                window,
                cx,
            );
            entry.laid_out_width = Some(AvailableSpace::Definite(bounds.size.width));
        }
        let clip = bounds.intersect(&window.content_mask().bounds);
        let slide_y = px(-4. * (1. - self.progress));
        let origin = point(bounds.origin.x, bounds.origin.y + slide_y);
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            entry.element.prepaint_at(origin, window, cx);
        });
        if self.closing {
            // Prevent clicks from hitting rows that are animating away.
            window.insert_hitbox(clip, gpui::HitboxBehavior::BlockMouse);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut guard = self.child.borrow_mut();
        let Some(entry) = guard.as_mut() else {
            return;
        };
        let clip = bounds.intersect(&window.content_mask().bounds);
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            entry.element.paint(window, cx);
        });
    }
}

/// Evaluates disclosure motion and lazily builds content only when visible
/// (either open or animating closed). Returns `None` when settled closed.
pub(crate) fn disclosure_opt<C: std::ops::DerefMut<Target = App>>(
    id: impl Into<ElementId>,
    open: bool,
    t: Theme,
    window: &mut Window,
    cx: &mut C,
    build: impl FnOnce(&mut Window, &mut C) -> AnyElement,
) -> Option<AnyElement> {
    let state = window.use_keyed_state((id.into(), "disclosure-body"), cx, |_, _| {
        Cell::new(RevealState::new(open))
    });
    let mut s = state.read(cx).get();
    let (progress, opacity, moving) =
        s.advance(open, t.reduce_motion, Instant::now(), OPEN_MS, CLOSE_MS);
    state.read(cx).set(s);
    if moving {
        window.request_animation_frame();
    }
    if !open && !moving {
        return None;
    }
    let content = build(window, cx);
    if !moving {
        return Some(content);
    }
    Some(DisclosureFrame::new(content, progress, opacity, !open).into_any_element())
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
        let state = window.use_keyed_state((self.id, "disclosure-box"), cx, |_, _| {
            Cell::new(RevealState::new(self.open))
        });
        let mut s = state.read(cx).get();
        let (progress, opacity, moving) = s.advance(
            self.open,
            self.t.reduce_motion,
            Instant::now(),
            OPEN_MS,
            CLOSE_MS,
        );
        state.read(cx).set(s);
        if moving {
            window.request_animation_frame();
        }
        if !self.open && !moving {
            return div().into_any_element();
        }
        let Some(content) = self.child else {
            return div().into_any_element();
        };
        if !moving {
            return content;
        }
        DisclosureFrame::new(content, progress, opacity, !self.open).into_any_element()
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
        let (p, a, moving) = st.advance(false, false, now, OPEN_MS, CLOSE_MS);
        assert_eq!((p, a, moving), (0., 0., false));

        // Open starts smoothly from 0.
        let (p0, _, moving0) = st.advance(true, false, now, OPEN_MS, CLOSE_MS);
        assert!(moving0 && p0 == 0.);
        now += Duration::from_millis(60);
        let (p_mid, a_mid, moving_mid) = st.advance(true, false, now, OPEN_MS, CLOSE_MS);
        assert!(moving_mid && p_mid > 0. && p_mid < 1. && a_mid > 0. && a_mid <= 1.);

        // Mid-flight close reverses from current progress without jumping.
        let (p_rev, _, moving_rev) = st.advance(false, false, now, OPEN_MS, CLOSE_MS);
        assert!(moving_rev && (p_rev - p_mid).abs() < 1e-4);

        now += Duration::from_millis(200);
        let (p_end, a_end, moving_end) = st.advance(false, false, now, OPEN_MS, CLOSE_MS);
        assert_eq!((p_end, a_end, moving_end), (0., 0., false));
    }

    #[test]
    fn reveal_state_respects_reduced_motion() {
        let now = Instant::now();
        let mut st = RevealState::new(false);
        assert_eq!(
            st.advance(true, true, now, OPEN_MS, CLOSE_MS),
            (1., 1., false)
        );
        assert_eq!(
            st.advance(false, true, now, OPEN_MS, CLOSE_MS),
            (0., 0., false)
        );
    }
}
