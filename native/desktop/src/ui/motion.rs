//! Paint a single moving fill behind rows, leaving their layout and hit areas alone.
use super::Theme;
use crate::shell::glide::bezier;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, ContentMask, Element, ElementId,
    GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, RenderOnce, Window, canvas, point,
    prelude::*, px, quad, size,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) const PICKER_EASE: [f32; 4] = [0.32, 0.72, 0.24, 1.];
const GLIDE: [f32; 4] = [0.25, 1., 0.3, 1.];

pub(crate) enum HoverPart {
    Trigger,
    Popup,
}

#[derive(Default)]
pub(crate) struct HoverPair {
    trigger: bool,
    popup: bool,
    pub timer: Option<gpui::Task<()>>,
}

impl HoverPair {
    // A single mouse move can deliver popup enter before trigger leave.
    pub(crate) fn update(&mut self, part: HoverPart, over: bool) -> bool {
        self.timer = None;
        match part {
            HoverPart::Trigger => self.trigger = over,
            HoverPart::Popup => self.popup = over,
        }
        self.trigger || self.popup
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Tween<const N: usize> {
    from: [f32; N],
    to: [f32; N],
    start: Instant,
}

impl<const N: usize> Tween<N> {
    pub(crate) fn new(value: [f32; N], now: Instant) -> Self {
        Self {
            from: value,
            to: value,
            start: now,
        }
    }

    pub(crate) fn sample(
        &mut self,
        target: [f32; N],
        now: Instant,
        duration_ms: f32,
        ease: [f32; 4],
        reduced: bool,
    ) -> ([f32; N], bool) {
        if reduced {
            *self = Self::new(target, now);
            return (target, false);
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32() * 1000.;
        let value = if self.from == self.to || elapsed >= duration_ms {
            self.from = self.to;
            self.to
        } else {
            let p = bezier(elapsed / duration_ms, ease);
            std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * p)
        };
        if self.to != target {
            self.from = value;
            self.to = target;
            self.start = now;
        }
        (value, self.from != self.to)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Fill {
    Sidebar,
    Search,
    Menu,
    Pickup,
    Title,
    Model,
    Rail,
    SelectedAgent,
    Thumb(Hsla),
    Segment(Hsla),
}

#[derive(Default)]
pub(crate) struct GlideFill(Rc<Cell<Option<Target>>>);

type Target = (Bounds<Pixels>, ContentMask<Pixels>);

#[derive(Clone, Copy)]
struct Position {
    rect: Tween<4>,
    alpha: Tween<1>,
    mask: ContentMask<Pixels>,
    width: Pixels,
}

impl GlideFill {
    // Only the current row contributes a target. Prepaint runs for all children
    // before the background paints, including rows inside nested disclosures.
    pub(crate) fn target(&self) -> impl IntoElement + use<> {
        let slot = self.0.clone();
        canvas(
            move |bounds, window, _| slot.set(Some((bounds, window.content_mask()))),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn layer(&self, kind: Fill, t: Theme) -> impl IntoElement + use<> {
        let slot = self.0.clone();
        let (id, duration, color, radius) = match kind {
            Fill::Sidebar => (
                "sidebar-fill",
                180.,
                t.c("shell-hover"),
                crate::settings::themes::radius("sidebar-item-radius", 8.),
            ),
            Fill::Model => ("model-fill", 190., t.c("bg-selected"), 6.),
            Fill::Search => ("search-fill", 90., t.c("bg-selected"), 6.),
            Fill::Menu => ("menu-fill", 190., t.c("bg-hover"), 6.),
            Fill::Pickup => ("pickup-fill", 180., t.c("composer-hover-fill"), 9.),
            Fill::Title => ("title-fill", 190., t.c("bg-hover"), 7.),
            Fill::Rail => ("rail-fill", 190., t.c("bg-hover"), 8.),
            Fill::SelectedAgent => ("agent-fill", 280., t.c("bg-selected"), 8.),
            Fill::Thumb(_) => ("effort-thumb", 230., t.c("composer-thumb"), 5.),
            Fill::Segment(_) => ("mode-thumb", 230., t.c("segment-thumb"), 11.),
        };
        canvas(
            {
                let slot = slot.clone();
                move |_, _, _| slot.set(None)
            },
            move |bounds, _, window, cx| {
                let state =
                    window.use_keyed_state(id, cx, |_, _| Cell::<Option<Position>>::default());
                let target = slot.take();
                let now = Instant::now();
                let rect = target.map(|(r, _)| {
                    [
                        (r.left() - bounds.left()).as_f32(),
                        (r.top() - bounds.top()).as_f32(),
                        r.size.width.as_f32(),
                        r.size.height.as_f32(),
                    ]
                });
                let thumb = matches!(kind, Fill::Thumb(_) | Fill::Segment(_));
                let persistent = thumb || matches!(kind, Fill::SelectedAgent);
                let mut pos = match (state.read(cx).get(), rect, target) {
                    (Some(pos), _, _) => pos,
                    (None, Some(rect), Some((_, mask))) => Position {
                        rect: Tween::new(rect, now),
                        alpha: Tween::new([if persistent { 1. } else { 0. }], now),
                        mask,
                        width: bounds.size.width,
                    },
                    _ => return,
                };
                if let Some((_, mask)) = target {
                    pos.mask = mask;
                }
                let ease = if matches!(kind, Fill::Sidebar | Fill::Pickup) {
                    [0.16, 1., 0.3, 1.]
                } else {
                    GLIDE
                };
                let next = rect.unwrap_or(pos.rect.to);
                // During the dial disclosure, the thumb follows the resizing
                // segments directly. Only a change of stop should slide it.
                let resizing = thumb && bounds.size.width != pos.width;
                pos.width = bounds.size.width;
                let ([x, y, w, h], moving) =
                    pos.rect
                        .sample(next, now, duration, ease, t.reduce_motion || resizing);
                let ([alpha], fading) = pos.alpha.sample(
                    [if target.is_some() { 1. } else { 0. }],
                    now,
                    160.,
                    [0., 0., 0.58, 1.],
                    t.reduce_motion,
                );
                if target.is_none() && !fading {
                    state.read(cx).set(None);
                    return;
                }
                state.read(cx).set(Some(pos));
                if moving || fading {
                    window.request_animation_frame();
                }
                let rect = Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h)));
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target(id, rect);
                let (line, border) = match kind {
                    Fill::Thumb(border) | Fill::Segment(border) => (0.5, border),
                    _ => (0., gpui::transparent_black()),
                };
                window.with_content_mask(Some(pos.mask), |window| {
                    window.paint_quad(quad(
                        rect,
                        px(radius),
                        color.opacity(alpha),
                        px(line),
                        border.opacity(alpha),
                        Default::default(),
                    ));
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

// Translate at prepaint so selection, child hitboxes and text all move together.
pub(crate) struct Translate {
    pub(crate) offset: gpui::Point<Pixels>,
    pub(crate) child: AnyElement,
}

impl Element for Translate {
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

#[derive(IntoElement)]
struct Entry<E: IntoElement + Styled + 'static> {
    element: E,
    offset: gpui::Point<Pixels>,
}

impl<E: IntoElement + Styled + 'static> RenderOnce for Entry<E> {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        Translate {
            offset: self.offset,
            child: self.element.into_any_element(),
        }
    }
}

fn enter_opacity(progress: f32, ms: u64) -> f32 {
    // Long slides finish their fade early. Short menus still reach full opacity.
    bezier(progress * ms.max(200) as f32 / 200., [0.25, 0.1, 0.25, 1.])
}

pub(crate) fn enter<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<gpui::ElementId>,
    offset: (f32, f32),
    ms: u64,
    t: Theme,
) -> gpui::AnyElement {
    if t.reduce_motion || ms == 0 {
        return element.into_any_element();
    }
    Entry {
        element,
        offset: point(px(0.), px(0.)),
    }
    .with_animation(
        id,
        Animation::new(Duration::from_millis(ms)),
        move |mut entry, p| {
            let shift = 1. - bezier(p, PICKER_EASE);
            entry.offset = point(px(shift * offset.0), px(shift * offset.1));
            entry.element = entry.element.opacity(enter_opacity(p, ms));
            entry
        },
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_menus_finish_opaque_and_long_slides_fade_in_by_200ms() {
        assert_eq!(enter_opacity(0., 100), 0.);
        assert_eq!(enter_opacity(1., 100), 1.);
        assert_eq!(enter_opacity(0.5, 400), 1.);
        assert_eq!(enter_opacity(0.5, 100), enter_opacity(0.25, 400));
    }

    #[test]
    fn moving_between_trigger_and_popup_cancels_close_in_either_event_order() {
        use HoverPart::{Popup, Trigger};
        let mut hover = HoverPair::default();
        assert!(hover.update(Trigger, true));
        assert!(hover.update(Popup, true));
        assert!(hover.update(Trigger, false));
        assert!(!hover.update(Popup, false));
        assert!(hover.update(Trigger, true));
        assert!(!hover.update(Trigger, false));
        assert!(hover.update(Popup, true));
    }

    #[test]
    fn changing_rows_mid_glide_keeps_current_position_and_size() {
        let start = Instant::now();
        let mut rect = Tween::new([0., 30.], start);
        let mut sample = |row, ms, reduced| {
            rect.sample(row, start + Duration::from_millis(ms), 190., GLIDE, reduced)
        };
        assert_eq!(sample([0., 30.], 0, false), ([0., 30.], false));
        assert!(sample([120., 44.], 0, false).1);
        let mid = sample([120., 44.], 36, false).0;
        assert!(mid[0] > 0. && mid[0] < 120. && mid[1] > 30. && mid[1] < 44.);
        assert_eq!(sample([30., 32.], 36, false).0, mid);
        assert_eq!(sample([30., 32.], 226, false), ([30., 32.], false));
        assert_eq!(sample([40., 22.], 227, true), ([40., 22.], false));
    }
}
