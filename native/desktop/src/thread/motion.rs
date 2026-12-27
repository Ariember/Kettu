//! Motion for virtual rows. Keep the original layout and ListState anchor.
use crate::{
    shell::glide::bezier,
    ui::{
        Theme, icon,
        motion::{Translate, Tween},
    },
};
use gpui::{
    AnyElement, App, Bounds, Entity, FocusHandle, IntoElement, ListState, Pixels, RenderOnce,
    Transformation, Window, div, point, prelude::*, px, size,
};
use std::{cell::Cell, time::Instant};

pub(super) fn rail_pulse(index: usize, color: gpui::Hsla, center: f32) -> AnyElement {
    use gpui::{Animation, AnimationExt as _, canvas, fill, size};
    let element = div()
        .absolute()
        .left(px(-1.))
        .top(px(center - 9.))
        .size(px(18.));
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
        large: Option<bool>,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    range: Option<(usize, usize)>,
    ms: f32,
    style: Style,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Rise,
    Fade,
    Fold,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Session,
    GroupItem,
    StepDetails,
}

impl Entrance {
    pub(super) fn tools(first: usize, last: usize) -> Self {
        Self::Tools {
            first,
            last,
            start: Instant::now(),
            large: None,
        }
    }

    pub(super) fn frame(
        active: &mut Option<Self>,
        reduced: bool,
        list: &ListState,
        metrics: super::cards::ToolMetrics,
        window: &Window,
    ) -> Option<Frame> {
        let now = Instant::now();
        let mut style = Style::Rise;
        let (range, start, duration) = match active.as_mut()? {
            Self::Session(start) => (None, *start.get_or_insert(now), 160.),
            Self::Tools {
                first,
                last,
                start,
                large,
            } => {
                // The first layout after opening supplies the new row bounds.
                if large.is_none() {
                    *large = large_disclosure(list, *first, *last, metrics);
                }
                if *large == Some(true) {
                    style = Style::Fade;
                }
                let stagger = if first == last {
                    40.
                } else {
                    delay(*last - *first)
                };
                (
                    Some((*first, *last)),
                    *start,
                    if style == Style::Fade {
                        150.
                    } else {
                        320. + stagger
                    },
                )
            }
        };
        let ms = now.saturating_duration_since(start).as_secs_f32() * 1000.;
        if reduced || ms >= duration {
            *active = None;
            return None;
        }
        window.request_animation_frame();
        Some(Frame { range, ms, style })
    }
}

fn delay(index: usize) -> f32 {
    index.min(8) as f32 * 20.
}

pub(super) fn height_limit(viewport: f32) -> f32 {
    if viewport.is_finite() && viewport > 0. {
        (viewport * 0.85).round().clamp(480., 960.)
    } else {
        640.
    }
}

fn large_disclosure(
    list: &ListState,
    first: usize,
    last: usize,
    metrics: super::cards::ToolMetrics,
) -> Option<bool> {
    let limit = height_limit(list.viewport_bounds().size.height.as_f32());
    if first != last && (last - first + 1) as f32 * metrics.step >= limit {
        return Some(true);
    }
    let first_row = list.bounds_for_item(first)?;
    let Some(last_row) = list.bounds_for_item(last) else {
        // A run extending beyond the measured window never needs per-step motion.
        return Some(true);
    };
    let mut content = (last_row.bottom() - first_row.top()).as_f32() - metrics.header;
    if last + 1 == list.item_count() {
        content -= super::THREAD_END_PADDING;
    }
    if first == 0 {
        content -= 32.;
    }
    if first != last {
        content -= metrics.footer();
    }
    Some(content >= limit)
}

// Only retain the presentation of a short, measured disclosure. The logical
// open state changes on click and no message text or host data is duplicated.
pub(super) struct Closing {
    first: usize,
    rows: Vec<super::ToolRowPlan>,
    start: Option<Instant>,
    interrupted: bool,
}

impl Closing {
    pub(super) fn capture(
        list: &ListState,
        first: usize,
        last: usize,
        metrics: super::cards::ToolMetrics,
        plan: impl FnMut(usize) -> super::ToolRowPlan,
    ) -> Option<Self> {
        if large_disclosure(list, first, last, metrics) != Some(false) {
            return None;
        }
        Some(Self {
            first,
            rows: (first..=last).map(plan).collect(),
            start: None,
            interrupted: false,
        })
    }

    pub(super) fn plan(&self, ix: usize) -> Option<super::ToolRowPlan> {
        self.rows.get(ix.checked_sub(self.first)?).copied()
    }

    pub(super) fn changed(&mut self, from: usize, prepended: usize) {
        if from <= self.first + self.rows.len() {
            self.interrupted = true;
            self.first += prepended;
        }
    }

    fn invalidate(&self, list: &ListState) {
        let end = (self.first + self.rows.len()).min(list.item_count());
        if self.first < end {
            list.remeasure_items(self.first..end);
        }
    }

    pub(super) fn finish(active: &mut Option<Self>, list: &ListState) {
        if let Some(previous) = active.take() {
            previous.invalidate(list);
        }
    }

    pub(super) fn frame(
        active: &mut Option<Self>,
        list: &ListState,
        interrupted: bool,
        now: Instant,
        window: &Window,
    ) -> Option<Frame> {
        let fold = active.as_mut()?;
        let ms = now
            .saturating_duration_since(*fold.start.get_or_insert(now))
            .as_secs_f32()
            * 1000.;
        if interrupted || fold.interrupted || ms >= 300. {
            Self::finish(active, list);
            return None;
        }
        fold.invalidate(list);
        window.request_animation_frame();
        Some(Frame {
            range: Some((fold.first, fold.first + fold.rows.len() - 1)),
            ms,
            style: Style::Fold,
        })
    }
}

fn fold_values(ms: f32) -> (f32, f32) {
    let height = 1. - bezier((ms - 40.) / 260., [0.22, 1., 0.36, 1.]);
    let alpha = 1. - bezier(ms / 120., [0.25, 0.1, 0.25, 1.]);
    (height, alpha)
}

#[derive(IntoElement)]
struct ClosingBody {
    index: usize,
    ms: f32,
    child: AnyElement,
}

impl RenderOnce for ClosingBody {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(("tool-fold", self.index), cx, |_, _| {
            Cell::<Option<Pixels>>::new(None)
        });
        let (height, alpha) = fold_values(self.ms);
        // Measure the unclipped child in normal layout on the first frame.
        let natural = if self.ms == 0. {
            None
        } else {
            state.read(cx).get()
        };
        let clip = div()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .when_some(natural, |d, h| d.h((h * height).round()));
        if alpha == 0. && natural.is_some() {
            return clip;
        }
        clip.child(
            div()
                .w_full()
                .flex_shrink_0()
                .opacity(alpha)
                .child(self.child),
        )
        .on_children_prepainted(move |bounds, _, cx| {
            state.read(cx).set(Some(bounds[0].size.height));
        })
        .child(div().absolute().inset_0().block_mouse_except_scroll())
    }
}

impl Frame {
    pub(super) fn closing(self, part: Part, index: usize) -> bool {
        self.style == Style::Fold
            && self.part() == part
            && self
                .range
                .is_some_and(|(first, last)| (first..=last).contains(&index))
    }

    fn part(self) -> Part {
        match self.range {
            None => Part::Session,
            Some((first, last)) if first == last => Part::StepDetails,
            Some(_) => Part::GroupItem,
        }
    }

    fn values(&self, index: usize) -> Option<(f32, f32)> {
        let (time, distance, fade) = match self.range {
            Some((first, last)) if (first..=last).contains(&index) => {
                if self.style == Style::Fade {
                    return Some((0., bezier(self.ms / 150., [0.25, 0.1, 0.25, 1.])));
                }
                let stagger = if first == last {
                    40.
                } else {
                    delay(index - first)
                };
                ((self.ms - stagger) / 320., 4., 1.)
            }
            Some(_) => return None,
            None => (self.ms / 160., 3., 0.15),
        };
        let remaining = 1. - bezier(time, [0.22, 1., 0.36, 1.]);
        Some((distance * remaining, 1. - fade * remaining))
    }

    // A disclosure keeps its existing header, focus ring and hit target still.
    pub(super) fn reveal(
        frame: Option<Self>,
        part: Part,
        index: usize,
        child: impl IntoElement,
    ) -> AnyElement {
        let child = child.into_any_element();
        if let Some(fold) = frame.filter(|f| f.closing(part, index)) {
            return ClosingBody {
                index,
                ms: fold.ms,
                child,
            }
            .into_any_element();
        }
        let Some((dy, alpha)) = frame
            .filter(|f| f.part() == part)
            .and_then(|f| f.values(index))
        else {
            return child;
        };
        if alpha >= 1. {
            return child;
        }
        Translate {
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

fn writing_exit(ms: f32) -> (f32, f32) {
    let height = 1. - bezier((ms - 120.) / 300., [0.22, 1., 0.36, 1.]);
    let opacity = 1. - bezier(ms / 150., [0.25, 0.1, 0.25, 1.]);
    (height, opacity)
}

pub(super) fn writing_label(
    session: usize,
    msg: usize,
    writing: bool,
    info: &crate::session::HostInfo,
    t: Theme,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    use super::turn::Phase;
    use gpui_component::tooltip::Tooltip;

    let key = ((session as u64) << 32) | msg as u64;
    // Keep the disclosure outside the Markdown measurement cache. Only a
    // label seen while writing can fade out, never one mounted from history.
    let state = window.use_keyed_state(("writing-label", key), cx, |_, _| {
        Cell::<Option<Instant>>::new(None)
    });
    let state = state.read(cx);
    let (height, opacity) = if writing {
        state.set(Some(Instant::now()));
        (1., 1.)
    } else {
        let elapsed = state.get()?.elapsed().as_secs_f32() * 1000.;
        if t.reduce_motion || elapsed >= 420. {
            state.set(None);
            return None;
        }
        window.request_animation_frame();
        writing_exit(elapsed)
    };
    let line_height = 20. * t.ui_scale();
    let mut slot = crate::ui::test_target(div(), "writing-label")
        .relative()
        .flex_none()
        .w_full()
        .h(px(30_f32.max(line_height) * height))
        .overflow_hidden();
    if opacity > 0. {
        let label = Phase::Writing.label(t);
        let still = t.reduce_motion || !writing;
        let text = if still {
            label.clone().into_any_element()
        } else {
            super::turn::glint(label.clone(), t)
        };
        let mark = crate::ui::row()
            .id(("writing-status", key))
            .when(writing, |d| d.role(gpui::Role::Status).aria_label(label))
            .when_some(info.generation_details(t.zh), |d, details| {
                d.tooltip(move |window, cx| Tooltip::new(details.clone()).build(window, cx))
            })
            .absolute()
            .bottom_0()
            .left_0()
            .gap(px(6.))
            .h(px(line_height))
            .text_size(px(12.5 * t.ui_scale()))
            .line_height(px(16. * t.ui_scale()))
            .text_color(t.c("thread-muted"))
            .opacity(opacity)
            .child(Phase::Writing.dots(
                "writing-dots",
                Theme {
                    reduce_motion: still,
                    ..t
                },
                12.,
                t.c("thread-fox"),
            ))
            .child(text);
        slot = slot.child(mark);
    }
    Some(slot.into_any_element())
}

#[derive(IntoElement)]
pub(super) struct JumpMark {
    pub(super) phase: Option<super::turn::Phase>,
    pub(super) hovered: bool,
    pub(super) ended: bool,
    pub(super) failure: bool,
    pub(super) t: Theme,
}

impl RenderOnce for JumpMark {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use super::turn::Phase;

        let t = self.t;
        let now = Instant::now();
        let dots = self.phase.or(self.failure.then_some(Phase::Waiting));
        let show = !self.hovered && dots.is_some();
        let target = [if show { 1. } else { 0. }];
        let state = window.use_keyed_state("jump-crossfade", cx, |_, _| {
            Cell::new((Tween::new(target, now), dots))
        });
        let state = state.read(cx);
        let (mut fade, previous) = state.get();
        let ([alpha], moving) =
            fade.sample(target, now, 160., [0.25, 0.1, 0.25, 1.], t.reduce_motion);
        let phase = dots.or(previous);
        state.set((fade, phase.filter(|_| moving || show)));
        if moving {
            window.request_animation_frame();
        }
        let mut mark = div().size(px(18.)).flex_none().relative();
        if alpha < 1. {
            let success = self.ended && !self.failure;
            let scale = 1. - 0.2 * alpha;
            let arrow = icon(
                "ArrowDown01Icon",
                18.,
                t.c(if success { "thread-fox" } else { "thread-ink" }),
            )
            .with_transformation(Transformation::scale(size(scale, scale)).with_alpha(1. - alpha));
            mark = mark.child(if success && !t.reduce_motion {
                jump_result(arrow.into_any_element(), false)
            } else {
                arrow.into_any_element()
            });
        }
        if let Some(phase) = phase.filter(|_| alpha > 0.) {
            let color = t.c(if self.failure { "danger" } else { "thread-fox" });
            let still = t.reduce_motion || self.failure || !show;
            mark = mark.child(div().absolute().inset(px(1.)).opacity(alpha).child(
                phase.scaled_dots(
                    "jump-turn-dots",
                    Theme {
                        reduce_motion: still,
                        ..t
                    },
                    16.,
                    color,
                    0.8 + 0.2 * alpha,
                ),
            ));
        }
        mark
    }
}

fn jump_result(child: AnyElement, failed: bool) -> AnyElement {
    use gpui::{Animation, AnimationExt as _};
    let delay = if failed { 340 } else { 600 };
    Translate {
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
    .into_any_element()
}

pub(super) fn jump(pill: impl IntoElement + 'static, reduced: bool, failed: bool) -> AnyElement {
    use gpui::{Animation, AnimationExt as _};
    if reduced {
        return pill.into_any_element();
    }
    let mut child = pill.into_any_element();
    if failed {
        child = jump_result(child, true);
    }
    Translate {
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
    let stops = [0., -3., 3., -2., 1.5, 0.];
    let step = progress * 5.;
    let i = (step as usize).min(4);
    let p = bezier(step - i as f32, [0.36, 0.07, 0.19, 0.97]);
    point(px(stops[i] + (stops[i + 1] - stops[i]) * p), px(0.))
}

struct Hover {
    over: bool,
    fade: Cell<Tween<1>>,
    focus: FocusHandle,
}

pub(super) struct Actions {
    pub(super) opacity: f32,
    pub(super) focus: FocusHandle,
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
        let state = window.use_keyed_state(("msg-actions", key), cx, |_, cx| Hover {
            over: false,
            fade: Cell::new(Tween::new([0.], now)),
            focus: cx.focus_handle().tab_stop(false),
        });
        let hover = state.read(cx);
        let focus = hover.focus.clone();
        let shown = pinned || window.last_input_was_touch() || focus.contains_focused(window, cx);
        let mut tween = hover.fade.get();
        let ([opacity], moving) = tween.sample(
            [if hover.over || shown { 1. } else { 0. }],
            now,
            140.,
            [0.25, 0.1, 0.25, 1.],
            reduced || shown,
        );
        hover.fade.set(tween);
        if moving {
            window.request_animation_frame();
        }
        Self {
            opacity,
            focus,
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

// The action stays the same size while its two glyphs trade places.
#[derive(IntoElement)]
pub(super) struct CopyGlyph {
    pub(super) copied: bool,
    pub(super) t: Theme,
}

impl RenderOnce for CopyGlyph {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { copied, t } = self;
        let now = Instant::now();
        let target = [if copied { 1. } else { 0. }];
        let state = window.use_keyed_state("copy-transition", cx, |_, _| {
            Cell::new([Tween::new(target, now); 2])
        });
        let state = state.read(cx);
        let mut tweens = state.get();
        let ([opacity], fading) =
            tweens[0].sample(target, now, 200., [0.25, 0.1, 0.25, 1.], t.reduce_motion);
        let ([scale], scaling) =
            tweens[1].sample(target, now, 300., [0.22, 1., 0.36, 1.], t.reduce_motion);
        state.set(tweens);
        if fading || scaling {
            window.request_animation_frame();
        }
        let layer = |name, color, alpha, amount| {
            let factor = 0.6 + 0.4 * amount;
            icon(name, 16., color)
                .absolute()
                .inset_0()
                .opacity(alpha)
                .with_transformation(Transformation::scale(size(factor, factor)))
        };
        div()
            .relative()
            .size(px(16.))
            .flex_none()
            .when(opacity < 1., |d| {
                d.child(layer(
                    "Copy01Icon",
                    t.c("icon-default"),
                    1. - opacity,
                    1. - scale,
                ))
            })
            .when(opacity > 0., |d| {
                d.child(layer("Tick02Icon", t.c("success"), opacity, scale))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_keeps_text_visible_and_tool_stagger_stays_local() {
        let session = |ms| {
            Frame {
                range: None,
                ms,
                style: Style::Rise,
            }
            .values(50)
            .unwrap()
        };
        assert_eq!(session(0.), (3., 0.85));
        assert_eq!(session(160.), (0., 1.));
        let tools = Frame {
            range: Some((10, 40)),
            ms: 120.,
            style: Style::Rise,
        };
        assert!(tools.values(9).is_none());
        assert!(tools.values(41).is_none());
        assert!(tools.values(10).unwrap().1 > tools.values(11).unwrap().1);
        assert_eq!(tools.values(40), Some((4., 0.)));
        assert_eq!(delay(40), 160.);
        assert!(tools.part() == Part::GroupItem);
        let details = |ms| Frame {
            range: Some((10, 10)),
            ms,
            style: Style::Rise,
        };
        assert!(details(0.).part() == Part::StepDetails);
        assert_eq!(details(40.).values(10), Some((4., 0.)));
        assert_eq!(details(360.).values(10), Some((0., 1.)));
        assert_eq!(details(150.).values(11), None);
    }

    #[test]
    fn closing_fades_before_folding_and_tall_tools_open_without_stagger() {
        assert_eq!(fold_values(0.), (1., 1.));
        let (height, opacity) = fold_values(40.);
        assert_eq!(height, 1.);
        assert!(opacity > 0. && opacity < 1.);
        let (height, opacity) = fold_values(120.);
        assert!(height > 0. && height < 1.);
        assert_eq!(opacity, 0.);
        assert_eq!(fold_values(300.), (0., 0.));
        assert_eq!(height_limit(0.), 640.);
        assert_eq!(height_limit(320.), 480.);
        assert_eq!(height_limit(800.), 680.);
        assert_eq!(height_limit(1440.), 960.);
        let tall = Frame {
            range: Some((10, 40)),
            ms: 80.,
            style: Style::Fade,
        };
        assert_eq!(tall.values(10), tall.values(40));
        let (dy, alpha) = tall.values(10).unwrap();
        assert_eq!(dy, 0.);
        assert!(alpha > 0. && alpha < 1.);
    }

    #[test]
    fn writing_fades_before_its_reserved_space_folds_away() {
        assert_eq!(writing_exit(0.), (1., 1.));
        let (height, alpha) = writing_exit(120.);
        assert_eq!(height, 1.);
        assert!(alpha > 0. && alpha < 1.);
        let (height, alpha) = writing_exit(150.);
        assert!(height > 0. && height < 1.);
        assert_eq!(alpha, 0.);
        assert_eq!(writing_exit(420.), (0., 0.));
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
        assert_eq!(jump_offset(0.8, true), point(px(1.5), px(0.)));
    }
}
