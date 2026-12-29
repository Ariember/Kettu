mod buttons;
pub(super) mod number;
pub(crate) use number::NumberField;
pub(crate) mod segments;
pub(crate) use buttons::{
    danger_btn, disabled_secondary_btn_small, ghost_btn, ghost_btn_small, primary_btn,
    primary_btn_small, secondary_btn, secondary_btn_small,
};

use gpui::{Animation, AnimationExt};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Bounds, BoxShadow, Context, Div, ElementId, FontWeight, Hsla, Image, ImageFormat,
    Pixels, ScrollHandle, SharedString, Stateful, Window, div, prelude::*, px,
};

use crate::{
    Workbench,
    shell::glide::bezier,
    ui::{Theme, col, icon, row},
};

struct RowReveal {
    scroll: ScrollHandle,
    started: Instant,
    from: Pixels,
    last: Pixels,
}

impl RowReveal {
    fn new(scroll: ScrollHandle, started: Instant) -> Self {
        let from = scroll.offset().y;
        Self {
            scroll,
            started,
            from,
            last: from,
        }
    }

    fn advance(&mut self, bounds: Bounds<Pixels>, now: Instant, reduced: bool) -> bool {
        let mut offset = self.scroll.offset();
        // A wheel gesture or a scrollbar drag always takes over from a jump.
        if offset.y != self.last {
            return false;
        }
        let center = self.scroll.bounds().center().y - bounds.center().y;
        let target = (offset.y + center).clamp(-self.scroll.max_offset().y, px(0.));
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        let progress = if reduced {
            1.
        } else {
            bezier(elapsed / 0.24, [0.25, 0.1, 0.25, 1.])
        };
        self.last = self.from + (target - self.from) * progress;
        offset.y = self.last;
        self.scroll.set_offset(offset);
        progress < 1. && target != self.from
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
pub(crate) enum PillTone {
    Neutral,
    Accent,
    Success,
    Warning,
}

#[derive(Copy, Clone)]
pub(crate) struct RowState<'a> {
    pub flashed: Option<&'static str>,
    pub flashed_item: Option<&'a str>,
    pub focused: Option<&'static str>,
    pub reveal_scroll: &'a std::cell::RefCell<Option<gpui::ScrollHandle>>,
    pub(crate) control_bounds: Option<&'a Rc<ControlBounds>>,
    pub narrow: bool,
    pub scale: f32,
}

impl RowState<'_> {
    pub(crate) fn apply(
        self,
        row: Stateful<Div>,
        id: &'static str,
        t: Theme,
        first: bool,
        title: &str,
    ) -> Stateful<Div> {
        self.for_item(None).decorate(row, id, t, first, title)
    }

    pub(crate) fn apply_item(
        self,
        row: Stateful<Div>,
        id: &'static str,
        t: Theme,
        first: bool,
        title: &str,
        item_id: &str,
    ) -> Stateful<Div> {
        self.for_item(Some(item_id))
            .decorate(row, id, t, first, title)
    }

    fn for_item(mut self, item_id: Option<&str>) -> Self {
        // A search result for a list member must not light up every peer
        // or scroll to the first one before the actual target is painted.
        if self.flashed_item != item_id {
            self.flashed = None;
        }
        self
    }

    fn decorate(
        self,
        row: Stateful<Div>,
        id: &'static str,
        t: Theme,
        first: bool,
        title: &str,
    ) -> Stateful<Div> {
        row.role(gpui::Role::Group)
            .aria_label(SharedString::new(title))
            .relative()
            .when(!first, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_t(px(0.5))
                        .border_color(t.c("border-subtle")),
                )
            })
            .when(self.flashed == Some(id), |el| {
                let mark = div()
                    .absolute()
                    .top(px(3.))
                    .bottom(px(3.))
                    .left(px(4.))
                    .right(px(4.))
                    .rounded(px(9.))
                    .bg(t.c("mark"));
                #[cfg(feature = "visual-tests")]
                let mark = mark.child(
                    gpui::canvas(
                        move |bounds, _, _| {
                            crate::visual_tests::record_target(&format!("flashed-{id}"), bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                );
                if t.reduce_motion {
                    el.child(mark)
                } else {
                    el.child(mark.with_animation(
                        "setting-highlight",
                        Animation::new(Duration::from_millis(1800)),
                        |el, progress| {
                            let ease = |p| bezier(p, [0.25, 0.1, 0.25, 1.]);
                            let phase = progress * 3.;
                            el.opacity(ease(phase) - ease(phase - 2.))
                        },
                    ))
                }
            })
            .when(self.focused.or(self.flashed) == Some(id), |el| {
                let focused = self.focused.is_some();
                let request = self.reveal_scroll.take();
                el.child(
                    gpui::canvas(
                        move |bounds, window, cx| {
                            if focused {
                                if let Some(scroll) = request {
                                    reveal_control(&scroll, bounds);
                                    window.request_animation_frame();
                                }
                                return;
                            }
                            let state = window.use_state(cx, |_, _| Cell::new(None::<RowReveal>));
                            let now = cx.background_executor().now();
                            let motion = request
                                .map(|scroll| RowReveal::new(scroll, now))
                                .or(state.read(cx).take());
                            if let Some(mut motion) = motion {
                                if motion.advance(bounds, now, t.reduce_motion) {
                                    state.read(cx).set(Some(motion));
                                }
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            })
    }
}

// Chromium uses "text-wrap: pretty" on page subtitles and wrapping notes.
// Keep a short pair of trailing words together without joining URLs, file
// paths, Chinese runs or parts of different paragraphs.
fn wrap_note(text: &str) -> SharedString {
    let Some((start, last)) = text.rsplit_once(' ') else {
        return text.to_owned().into();
    };
    let previous = start.rsplit(char::is_whitespace).next().unwrap_or_default();
    let word = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|c| c.is_ascii_alphabetic() || b".,!?'-".contains(&c))
    };
    if word(last) && word(previous) && previous.len() + last.len() <= 18 {
        format!("{start}\u{a0}{last}").into()
    } else {
        text.to_owned().into()
    }
}

// GPUI counts the space after the last word when choosing wrap points.
// Chromium discards that space. Allow the advance of one Inter space (9/32 em)
// inside the existing page margin for prose with word boundaries.
fn hanging_space(text: &str, size: f32) -> gpui::Pixels {
    px(if text.contains(' ') {
        -size * (9. / 32.)
    } else {
        0.
    })
}

pub(crate) fn page_header(t: Theme, title: &str, subtitle: &str) -> Div {
    col()
        .gap(px(4.))
        .child(
            div()
                .when_some(crate::settings::themes::heading(), |el, family| {
                    el.font_family(family)
                })
                .text_size(px(24. * t.ui_scale()))
                .line_height(px(32. * t.ui_scale()))
                .font_weight(crate::ui::text_medium(title))
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .when(!subtitle.is_empty(), |el| {
            el.child(
                div()
                    .mr(hanging_space(subtitle, t.ui))
                    .text_size(px(t.ui))
                    .line_height(px(20. * t.ui_scale()))
                    .text_color(t.c("shell-text"))
                    .child(wrap_note(subtitle)),
            )
        })
}

pub(crate) fn subpage_header(
    t: Theme,
    id: impl Into<ElementId>,
    back_label: &str,
    title: &str,
    subtitle: &str,
    cx: &mut Context<Workbench>,
    on_back: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Div {
    col()
        .gap(px(10.))
        .child(
            row().child(
                button(t, id, back_label)
                    .gap(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .ml(px(-8.))
                    .rounded(px(6.))
                    .text_size(px(12.5 * t.ui_scale()))
                    .font_weight(crate::ui::text_medium(back_label))
                    .text_color(t.c("shell-muted"))
                    .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                    .on_click(cx.listener(move |this, _, window, cx| on_back(this, window, cx)))
                    .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
                    .child(SharedString::from(back_label.to_owned())),
            ),
        )
        .child(page_header(t, title, subtitle))
}

pub(crate) fn first_group_head(
    t: Theme,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    group_head_with_margin(t, 20., label, count, right, desc)
}

pub(crate) fn group_head(
    t: Theme,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    group_head_with_margin(t, 24., label, count, right, desc)
}

fn group_head_with_margin(
    t: Theme,
    top_margin: f32,
    label: &str,
    count: Option<usize>,
    right: Option<AnyElement>,
    desc: Option<&str>,
) -> Div {
    col()
        .mt(px(top_margin))
        .gap(px(2.))
        .child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(14. * t.ui_scale()))
                                .line_height(px(20. * t.ui_scale()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(label.to_owned())),
                        )
                        .when_some(count, |el, n| {
                            el.child(
                                div()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("shell-faint"))
                                    .child(format!("· {n}")),
                            )
                        }),
                )
                .when_some(right, |el, action| el.child(action)),
        )
        .when_some(desc, |el, text| {
            el.child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20. * t.ui_scale()))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(text.to_owned())),
            )
        })
}

fn button(t: Theme, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(SharedString::new(label))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                    .spread_radius(px(1.5))
                    .inset(),
            ])
        })
        .cursor_pointer()
}

// GPUI passes the standard deviation to the shader. CSS specifies twice that value.
pub(super) fn css_shadow(y: f32, blur: f32, color: Hsla) -> BoxShadow {
    BoxShadow::new(px(0.), px(y), color).blur_radius(px(blur / 2.))
}

pub(crate) fn card_shadows(t: Theme, focused: bool) -> Vec<BoxShadow> {
    let ink = t.c("canvas-ink");
    let mut shadows = vec![css_shadow(0., 0., t.c("border-subtle")).spread_radius(px(0.5))];
    if !t.dark {
        shadows.push(css_shadow(1., 1., ink.opacity(0.1)).spread_radius(px(-1.)));
    }
    shadows.push(css_shadow(
        1.,
        2.,
        ink.opacity(if t.dark { 0.4 } else { 0.05 }),
    ));
    if focused {
        shadows.push(css_shadow(0., 0., t.c("shell-accent-soft")).spread_radius(px(3.)));
    }
    shadows
}

pub(crate) fn card(t: Theme, first_without_group: bool) -> Div {
    col()
        .mt(px(if first_without_group { 24. } else { 12. }))
        .rounded(px(super::themes::radius("radius-card", 12.)))
        .bg(t.c("shell-card"))
        .shadow(card_shadows(t, false))
        .overflow_hidden()
}

// GPUI rounds each absolute length to a device pixel separately. At 125%
// DPI two 10px insets would each round down to 12 physical pixels. Split
// the snapped total so a wrapped label keeps its full height across rows.
fn row_insets(scale: f32) -> (gpui::Pixels, gpui::Pixels) {
    let total = (20. * scale).round();
    let top = (total / 2.).floor();
    (px(top / scale), px((total - top) / scale))
}

pub(crate) fn setting_row(
    t: Theme,
    row_id: &'static str,
    state: RowState<'_>,
    first: bool,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> Stateful<Div> {
    // GPUI paints siblings in insertion order. Install the flash before the
    // label and its control so their foreground colors stay unchanged.
    let base = state.apply(div().id(row_id), row_id, t, first, title);
    row_contents(base, t, state, title, desc, control)
}

pub(super) fn setting_content(
    t: Theme,
    state: RowState<'_>,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> Div {
    row_contents(div(), t, state, title, desc, control)
}

pub(super) fn reveal_control(scroll: &ScrollHandle, bounds: Bounds<Pixels>) {
    let viewport = scroll.bounds();
    let above = viewport.top() - bounds.top() + px(6.);
    let below = viewport.bottom() - bounds.bottom() - px(6.);
    if above > px(0.) || below < px(0.) {
        let mut offset = scroll.offset();
        offset.y += if above > px(0.) { above } else { below };
        scroll.set_offset(offset);
    }
}

#[derive(Default)]
pub(crate) struct ControlBounds {
    rows: RefCell<Vec<(gpui::FocusHandle, Bounds<Pixels>)>>,
}

impl ControlBounds {
    pub(super) fn reveal_focused(
        &self,
        scroll: &ScrollHandle,
        window: &Window,
        cx: &gpui::App,
    ) -> bool {
        let rows = self.rows.borrow();
        let Some((_, bounds)) = rows
            .iter()
            .find(|(scope, _)| scope.contains_focused(window, cx))
        else {
            return false;
        };
        reveal_control(scroll, *bounds);
        true
    }
}

#[derive(IntoElement)]
struct RowControl {
    content: Div,
    bounds: Option<Rc<ControlBounds>>,
}

impl RowControl {
    fn new(state: RowState<'_>, control: impl IntoElement) -> Self {
        let content = if state.narrow {
            row().max_w_full().flex_wrap().gap(px(8.))
        } else {
            div().flex_shrink_0()
        };
        Self {
            content: content.child(control),
            bounds: state.control_bounds.cloned(),
        }
    }
}

impl RenderOnce for RowControl {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        // Keep the bounds and focus scopes from the same frame as the tab order.
        let scope = window.use_state(cx, |_, cx| cx.focus_handle());
        let focus = scope.read(cx).clone();
        self.content
            .track_focus(&focus)
            .when_some(self.bounds, |el, controls| {
                el.on_children_prepainted(move |children, _, _| {
                    if let Some(&bounds) = children.first() {
                        controls.rows.borrow_mut().push((focus.clone(), bounds));
                    }
                })
            })
            .id("setting-row-control")
    }
}

fn row_contents<E: gpui::ParentElement + gpui::Styled>(
    base: E,
    t: Theme,
    state: RowState<'_>,
    title: &str,
    desc: Option<&str>,
    control: impl IntoElement,
) -> E {
    let control = RowControl::new(state, control);
    if state.narrow {
        // Reserve three quarters for text so switches fit beside it, but
        // segmented controls stay below their changing descriptions.
        base.flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .py(px(12.))
            .px(px(14.))
            .gap_x(px(16.))
            .gap_y(px(8.))
            .child(row_label(t, title, desc).flex_basis(gpui::relative(0.75)))
            .child(control)
    } else {
        let (top, bottom) = row_insets(state.scale);
        base.flex()
            .flex_row()
            .items_center()
            .min_h(px(60. * t.ui_scale()))
            .pt(top)
            .pb(bottom)
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(24.))
            .justify_between()
            .child(row_label(t, title, desc))
            .child(control)
    }
}

pub(crate) fn setting_block_row(
    t: Theme,
    slot: (&'static str, RowState<'_>, bool),
    text: (&str, Option<&str>),
    header_right: Option<AnyElement>,
    body: impl IntoElement,
) -> Stateful<Div> {
    let (row_id, state, first) = slot;
    let (title, desc) = text;
    let header_right = header_right.map(|control| RowControl::new(state, control));
    let head = if state.narrow {
        col()
            .gap(px(10.))
            .child(row_label(t, title, desc).w_full())
            .children(header_right)
    } else {
        row()
            .min_h(px(40.))
            .justify_between()
            .gap(px(24.))
            .child(row_label(t, title, desc))
            .children(header_right)
    };

    let base = state.apply(col().id(row_id).gap(px(10.)), row_id, t, first, title);
    if state.narrow {
        base.py(px(12.)).px(px(14.)).child(head).child(body)
    } else {
        let (top, bottom) = row_insets(state.scale);
        base.min_h(px(60. * t.ui_scale()))
            .justify_center()
            .pt(top)
            .pb(bottom)
            .pl(px(16.))
            .pr(px(12.))
            .child(head)
            .child(body)
    }
}

pub(crate) fn nav_row(
    t: Theme,
    slot: (impl Into<ElementId>, bool, bool),
    leading: Option<AnyElement>,
    text: (&str, Option<&str>),
    trailing_meta: Option<&str>,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    let (id, first, narrow) = slot;
    let (title, desc) = text;
    let narrow = narrow && trailing_meta.is_some();
    button(t, id, title)
        .min_h(px(60. * t.ui_scale()))
        .when(narrow, |el| {
            el.flex_col()
                .items_start()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
        })
        .when(!narrow, |el| {
            el.py(px(10.)).pl(px(16.)).pr(px(12.)).gap(px(12.))
        })
        .justify_between()
        .when(!first, |el| {
            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
        })
        .hover(|s| s.bg(t.c("shell-hover")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(
            row()
                .when(narrow, |el| el.w_full())
                .when(!narrow, |el| el.flex_1())
                .min_w_0()
                .gap(px(12.))
                .when_some(leading, |el, lead| {
                    el.child(div().flex_shrink_0().child(lead))
                })
                .child(row_label_inner(t, title, desc, true)),
        )
        .child(
            row()
                .flex_shrink_0()
                .gap(px(6.))
                .when_some(trailing_meta, |el, meta| {
                    el.child(
                        div()
                            .text_size(px(12. * t.ui_scale()))
                            .line_height(px(16. * t.ui_scale()))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(meta.to_owned())),
                    )
                })
                .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
        )
}

pub(crate) fn row_label(t: Theme, title: &str, desc: Option<&str>) -> Div {
    row_label_inner(t, title, desc, false)
}

fn row_label_inner(t: Theme, title: &str, desc: Option<&str>, single_line: bool) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .when(single_line, |d| d.truncate())
                .text_size(px(t.ui))
                .line_height(px(20. * t.ui_scale()))
                .font_weight(crate::ui::text_medium(title))
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(title.to_owned())),
        )
        .when_some(desc, |el, d| {
            el.child(
                div()
                    .when(single_line, |d| d.truncate())
                    .when(!single_line, |el| {
                        el.mr(hanging_space(d, 12. * t.ui_scale()))
                    })
                    .text_size(px(12. * t.ui_scale()))
                    .line_height(px(16. * t.ui_scale()))
                    .text_color(t.c("shell-muted"))
                    .child(if single_line {
                        SharedString::from(d.to_owned())
                    } else {
                        wrap_note(d)
                    }),
            )
        })
}

fn switch_inset(scale: f32) -> f32 {
    // Chromium snaps each side of the transparent 2px switch border down independently.
    (2. * scale).floor() / scale
}

#[derive(IntoElement)]
struct SwitchTrack {
    on: bool,
    reduced: bool,
    width: f32,
    height: f32,
    radius: f32,
    thumb_radius: f32,
    color: Hsla,
    thumb: Hsla,
    shadow: Hsla,
}

impl SwitchTrack {
    fn new(t: Theme, on: bool, disabled: bool) -> Self {
        // Resolve colors and dimensions now. RenderOnce runs after the
        // protected dialog's built-in theme scope has exited.
        let fill = |color: Hsla| {
            if disabled {
                t.c("shell-card").blend(color.opacity(0.45))
            } else {
                color
            }
        };
        Self {
            on,
            reduced: t.reduce_motion,
            width: super::themes::length("switch-width", 32.).clamp(24., 48.),
            height: super::themes::length("switch-height", 20.).clamp(14., 28.),
            radius: super::themes::radius("switch-radius", 6.),
            thumb_radius: super::themes::radius("switch-thumb-radius", 4.5),
            color: fill(t.c(if on {
                "shell-switch-on"
            } else {
                "shell-toggle-off"
            })),
            thumb: fill(t.c("switch-thumb")),
            shadow: t
                .c("canvas-ink")
                .opacity(if disabled { 0.22 * 0.45 } else { 0.22 }),
        }
    }
}

impl RenderOnce for SwitchTrack {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        use crate::ui::motion::Tween;
        use gpui::{Rgba, canvas, fill, point, size};

        let inset = switch_inset(window.scale_factor());
        let thumb_size = px(self.height.min(self.width) - 2. * inset);
        let now = Instant::now();
        let Rgba { r, g, b, a } = self.color.into();
        let color = [r, g, b, a];
        let stop = [if self.on { 1. } else { 0. }];
        let state = window.use_keyed_state("switch-motion", cx, |_, _| {
            Cell::new((Tween::new(stop, now), Tween::new(color, now)))
        });
        let (mut slide, mut tint) = state.read(cx).get();
        let ([progress], moving) =
            slide.sample(stop, now, 280., [0.22, 1., 0.36, 1.], self.reduced);
        let ([r, g, b, a], fading) =
            tint.sample(color, now, 220., [0.25, 0.1, 0.25, 1.], self.reduced);
        state.read(cx).set((slide, tint));
        if moving || fading {
            window.request_animation_frame();
        }
        div()
            .flex_none()
            .w(px(self.width))
            .h(px(self.height))
            .rounded(px(self.radius))
            .bg(Rgba { r, g, b, a })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let travel = bounds.size.width - px(inset * 2.) - thumb_size;
                        let offset = point(px(inset) + travel * progress, px(inset));
                        let thumb =
                            Bounds::new(bounds.origin + offset, size(thumb_size, thumb_size));
                        let radius = px(self.thumb_radius);
                        window.paint_drop_shadows(
                            thumb,
                            radius.into(),
                            &[css_shadow(1., 3., self.shadow)],
                        );
                        window.paint_quad(fill(thumb, self.thumb).corner_radii(radius));
                    },
                )
                .size_full(),
            )
    }
}

pub(crate) fn switch_btn(
    t: Theme,
    id: impl Into<ElementId>,
    on: bool,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_toggle: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    switch_base(t, id, on, disabled).when(!disabled, |button| {
        button.on_click(cx.listener(move |this, _, window, cx| on_toggle(this, window, cx)))
    })
}

pub(crate) fn switch_base(
    t: Theme,
    id: impl Into<ElementId>,
    on: bool,
    disabled: bool,
) -> Stateful<Div> {
    // The hit target extends 6px past each edge of the track (44 x 32 by default).
    let track = SwitchTrack::new(t, on, disabled);
    let id = id.into();
    let button = row();
    #[cfg(feature = "visual-tests")]
    let button = crate::ui::test_target(button, &format!("switch-{id}"));
    button
        .id(id)
        .role(gpui::Role::Switch)
        .aria_toggled(on.into())
        .flex_none()
        .w(px(track.width + 12.))
        .h(px(track.height + 12.))
        .m(px(-6.))
        .justify_center()
        .rounded(px(8.))
        .when(!disabled, |s| {
            s.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        css_shadow(0., 0., t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
        })
        .child(track)
}

pub(crate) fn segmented<V: Copy + Eq + 'static>(
    t: Theme,
    id_prefix: &'static str,
    current: V,
    options: &[(V, &str)],
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    segmented_enabled(t, id_prefix, current, options, true, cx, on_select)
}

pub(crate) fn segmented_enabled<V: Copy + Eq + 'static>(
    t: Theme,
    id_prefix: &'static str,
    current: V,
    options: &[(V, &str)],
    enabled: bool,
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    segmented_when(t, id_prefix, current, options, |_| enabled, cx, on_select)
}

pub(crate) fn segmented_small<V: Copy + Eq + 'static>(
    t: Theme,
    id_prefix: &'static str,
    current: V,
    options: &[(V, &str)],
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    segment_track::<true, _>(t, id_prefix, current, options, |_| true, cx, on_select)
}

pub(crate) fn segmented_when<V: Copy + Eq + 'static>(
    t: Theme,
    id_prefix: &'static str,
    current: V,
    options: &[(V, &str)],
    available: impl Fn(V) -> bool,
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    segment_track::<false, _>(t, id_prefix, current, options, available, cx, on_select)
}

pub(super) fn segment_track<const SMALL: bool, V: Copy + Eq + 'static>(
    t: Theme,
    id_prefix: &'static str,
    current: V,
    options: &[(V, &str)],
    available: impl Fn(V) -> bool,
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    segments::render::<SMALL, _>(t, id_prefix, current, options, available, cx, on_select)
}

fn flag(t: Theme, source: &Arc<Image>) -> Div {
    div()
        .relative()
        .w(px(16.))
        .h(px(16. * 2. / 3.))
        .child(gpui::img(source.clone()).size_full().rounded(px(2.)))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(2.))
                .border(px(0.5))
                .border_color(t.c("border-subtle")),
        )
}

pub(crate) fn us_flag(t: Theme) -> Div {
    static FLAG: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../../../node_modules/country-flag-icons/3x2/US.svg").to_vec(),
        ))
    });
    flag(t, &FLAG)
}

pub(crate) fn cn_flag(t: Theme) -> Div {
    static FLAG: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../../../node_modules/country-flag-icons/3x2/CN.svg").to_vec(),
        ))
    });
    flag(t, &FLAG)
}

pub(crate) fn select_trigger(
    t: Theme,
    menu_id: &'static str,
    open_menu: Option<&'static str>,
    leading_icon: Option<&'static str>,
    current_label: &str,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let lead = leading_icon.map(|ic| icon(ic, 14., t.c("shell-muted")).into_any_element());
    select_trigger_lead(t, menu_id, open_menu, lead, current_label, cx)
}

pub(super) fn select_button(
    t: Theme,
    id: impl Into<ElementId>,
    label: &str,
    open: bool,
) -> Stateful<Div> {
    let outline = |line| vec![css_shadow(0., 0., line).spread_radius(px(1.))];
    button(t, id, label)
        .aria_expanded(open)
        .h(px(32. * t.ui_scale()))
        .max_w_full()
        .px(px(10.))
        .gap(px(8.))
        .justify_between()
        .rounded(px(8.))
        .bg(t.c("shell-card"))
        .shadow(outline(t.c(if open {
            "shell-muted"
        } else {
            "shell-line-strong"
        })))
        .when(!open, |el| {
            el.hover(|s| s.shadow(outline(t.c("border-strong"))))
        })
}

pub(crate) fn select_trigger_lead(
    t: Theme,
    menu_id: &'static str,
    open_menu: Option<&'static str>,
    leading: Option<AnyElement>,
    current_label: &str,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    select_trigger_keyed(
        t,
        menu_id,
        0,
        open_menu == Some(menu_id),
        leading,
        current_label,
        cx,
    )
}

pub(super) fn select_trigger_keyed(
    t: Theme,
    menu_id: &'static str,
    item: usize,
    is_open: bool,
    leading: Option<AnyElement>,
    current_label: &str,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    super::select::trigger_keyed(
        select_button(t, menu_id, current_label, is_open).w(px(210. * t.ui_scale())),
        menu_id,
        item,
        is_open,
        cx,
    )
    .child(
        row()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .when_some(leading, |el, lead| {
                el.child(
                    row()
                        .w(px(16.))
                        .h(px(16.))
                        .flex_shrink_0()
                        .justify_center()
                        .child(lead),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(current_label.to_owned())),
            ),
    )
    .child(icon("ArrowDown01Icon", 14., t.c("shell-faint")))
}

pub(crate) fn inline_select_menu<V: Copy + Eq + 'static>(
    t: Theme,
    menu_id: &'static str,
    current: V,
    options: &[(V, &str, Option<&str>)],
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Clone + 'static,
) -> Div {
    inline_select_menu_lead(
        t,
        menu_id,
        current,
        options,
        None::<fn(Theme, V) -> AnyElement>,
        cx,
        on_pick,
    )
}

pub(crate) fn inline_select_menu_lead<V: Copy + Eq + 'static, F: Fn(Theme, V) -> AnyElement>(
    t: Theme,
    menu_id: &'static str,
    current: V,
    options: &[(V, &str, Option<&str>)],
    lead_fn: Option<F>,
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Clone + 'static,
) -> Div {
    select_choices(
        t,
        menu_id,
        current,
        options,
        (lead_fn, |_| true),
        cx,
        on_pick,
    )
}

pub(crate) fn inline_select_menu_enabled<V: Copy + Eq + 'static>(
    t: Theme,
    menu_id: &'static str,
    current: V,
    options: &[(V, &str, Option<&str>)],
    enabled: impl Fn(V) -> bool,
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Clone + 'static,
) -> Div {
    select_choices(
        t,
        menu_id,
        current,
        options,
        (None::<fn(Theme, V) -> AnyElement>, enabled),
        cx,
        on_pick,
    )
}

pub(super) fn menu_shadows(t: Theme) -> Vec<BoxShadow> {
    vec![
        css_shadow(0., 0., t.c("shell-line-strong")).spread_radius(px(0.5)),
        css_shadow(12., 32., gpui::black().opacity(0.16)).spread_radius(px(-8.)),
    ]
}

pub(super) fn menu_item(
    item: Stateful<Div>,
    t: Theme,
    selected: bool,
    enabled: bool,
    rich: bool,
) -> Stateful<Div> {
    item.role(gpui::Role::MenuItem)
        .aria_selected(selected)
        .min_h(px(if rich { 44. } else { 32. } * t.ui_scale()))
        .px(px(10.))
        .when(rich, |el| el.py(px(6.)))
        .gap(px(9.))
        .rounded(px(8.))
        .text_color(t.c(if selected { "shell-ink" } else { "shell-text" }))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
        })
        .when(!enabled, |el| el.opacity(0.45).cursor_default())
}

fn select_choices<V: Copy + Eq + 'static, F: Fn(Theme, V) -> AnyElement>(
    t: Theme,
    menu_id: &'static str,
    current: V,
    options: &[(V, &str, Option<&str>)],
    behavior: (Option<F>, impl Fn(V) -> bool),
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Clone + 'static,
) -> Div {
    let (lead_fn, enabled) = behavior;
    let mut items = Vec::with_capacity(options.len());
    let mut enabled_items = Vec::with_capacity(options.len());
    let mut selected = 0;

    for (idx, (val, label, hint)) in options.iter().copied().enumerate() {
        let on_pick = on_pick.clone();
        let active = val == current;
        if active {
            selected = idx;
        }
        let leading = lead_fn.as_ref().map(|f| f(t, val));
        let available = enabled(val);
        enabled_items.push(available);
        let item = row().id((menu_id, idx)).aria_label(label.to_owned());
        let item = menu_item(item, t, active, available, hint.is_some())
            .justify_between()
            .when_some(hint, |el, description| {
                el.aria_description(description.to_owned())
            })
            .when(available, |s| {
                s.on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.open_menu = None;
                    this.settings.select_anchor.restore_focus(window, cx);
                    on_pick(this, val, window, cx);
                    cx.notify();
                }))
            })
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(9.))
                    .when_some(leading, |el, lead| {
                        el.child(
                            row()
                                .w(px(16.))
                                .h(px(16.))
                                .flex_shrink_0()
                                .justify_center()
                                .child(lead),
                        )
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui))
                                    .line_height(px(20. * t.ui_scale()))
                                    .font_weight(if active {
                                        crate::ui::text_medium(label)
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .child(SharedString::from(label.to_owned())),
                            )
                            .when_some(hint, |el, h| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(12. * t.ui_scale()))
                                        .line_height(px(16. * t.ui_scale()))
                                        .text_color(t.c("shell-faint"))
                                        .child(SharedString::from(h.to_owned())),
                                )
                            }),
                    ),
            )
            .when(active, |el| {
                el.child(icon("Tick02Icon", 14., t.c("shell-ink")))
            });
        items.push(item);
    }

    super::select::choices(t, menu_id, items, selected, enabled_items, cx)
}

pub(crate) fn status_pill(t: Theme, tone: PillTone, label: &str) -> Div {
    let (bg, fg) = match tone {
        PillTone::Neutral => (t.c("info-tint"), t.c("shell-muted")),
        PillTone::Accent => (t.c("shell-accent-soft"), t.c("control-on")),
        PillTone::Success => (t.c("success-tint"), t.c("success")),
        PillTone::Warning => (t.c("settings-warn-bg"), t.c("settings-warn-ink")),
    };
    row()
        .h(px(22. * t.ui_scale()))
        .px(px(8.))
        .rounded(px(999.))
        .bg(bg)
        .text_size(px(11.5 * t.ui_scale()))
        .font_weight(crate::ui::text_medium(label))
        .text_color(fg)
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn kbd_cap(t: Theme, label: &str) -> Div {
    let mut shadows = vec![css_shadow(0., 0., t.c("border-default")).spread_radius(px(0.5))];
    if !t.dark {
        shadows.push(css_shadow(1., 1., t.c("canvas-ink").opacity(0.1)).spread_radius(px(-1.)));
        shadows.push(css_shadow(1., 2., t.c("canvas-ink").opacity(0.05)));
    }
    row()
        .min_w(px(22. * t.ui_scale()))
        .h(px(22. * t.ui_scale()))
        .px(px(6.))
        .justify_center()
        .rounded(px(7.2))
        .bg(t.c("shell-card"))
        .shadow(shadows)
        .text_size(px(12. * t.ui_scale()))
        .line_height(px(16. * t.ui_scale()))
        .font_weight(crate::ui::text_medium(label))
        .text_color(t.c("text-secondary"))
        .child(SharedString::from(label.to_owned()))
}

pub(crate) fn kbd_combo(t: Theme, caps: &[String]) -> Div {
    let mut r = row().gap(px(4.));
    for cap in caps {
        r = r.child(kbd_cap(t, cap));
    }
    r
}

pub(crate) fn empty_state_card(
    t: Theme,
    glyph: &'static str,
    title: &str,
    detail: &str,
    action: Option<AnyElement>,
) -> Div {
    col()
        .mt(px(10.))
        .py(px(24.))
        .px(px(20.))
        .items_center()
        .gap(px(8.))
        .rounded(px(12.))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w(px(34.))
                .h(px(34.))
                .justify_center()
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .child(icon(glyph, 17., t.c("shell-muted"))),
        )
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(crate::ui::text_medium(title))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(title.to_owned())),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_size(px(12. * t.ui_scale()))
                .line_height(px(17. * t.ui_scale()))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(detail.to_owned())),
        )
        .when_some(action, |el, act| el.child(div().mt(px(4.)).child(act)))
}

#[cfg(test)]
mod tests {
    use super::{switch_inset, wrap_note};

    #[test]
    fn dynamic_highlight_skips_the_list_and_non_matching_siblings() {
        let scroll = std::cell::RefCell::new(None);
        let rows = super::RowState {
            flashed: Some("allowed-apps"),
            flashed_item: Some("second"),
            focused: None,
            reveal_scroll: &scroll,
            control_bounds: None,
            narrow: false,
            scale: 1.,
        };
        assert!(rows.for_item(None).flashed.is_none());
        assert!(rows.for_item(Some("first")).flashed.is_none());
        assert_eq!(rows.for_item(Some("second")).flashed, Some("allowed-apps"));
        let list = super::RowState {
            flashed_item: None,
            ..rows
        };
        assert_eq!(list.for_item(None).flashed, Some("allowed-apps"));
        assert!(list.for_item(Some("second")).flashed.is_none());
    }

    #[test]
    fn wrapping_notes_keep_the_final_pair_of_words_together() {
        assert_eq!(
            wrap_note("Changes apply at once.").as_ref(),
            "Changes apply at\u{a0}once."
        );
        for unchanged in [
            "中文 立即生效。",
            "See https://example.org",
            "One\ntwo",
            "A long folder/name",
        ] {
            assert_eq!(wrap_note(unchanged).as_ref(), unchanged);
        }
    }

    #[test]
    fn settings_rows_keep_total_padding_and_minimum_height_at_each_scale() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let (top, bottom) = super::row_insets(scale);
            let snapped = |p: gpui::Pixels| (p.as_f32() * scale - 0.5).ceil();
            let padding = snapped(top) + snapped(bottom);
            assert_eq!(padding, 20. * scale);
            assert!((snapped(top) - snapped(bottom)).abs() <= 1.);
            for (lines, height) in [(1., 60.), (2., 72.), (3., 88.)] {
                let content = (20. + lines * 16.) * scale;
                assert_eq!((content + padding).max(60. * scale), height * scale);
            }
        }
    }

    #[test]
    fn switch_thumb_preserves_equal_device_pixel_insets_at_fractional_scale() {
        for (scale, edge, thumb) in [
            (1., 2., 16.),
            (1.25, 2., 21.),
            (1.5, 3., 24.),
            (1.75, 3., 29.),
            (2., 4., 32.),
        ] {
            let inset = switch_inset(scale);
            assert_eq!((inset * scale).round(), edge);
            assert_eq!(((20. - 2. * inset) * scale).round(), thumb);
            assert_eq!(32. * scale - edge - thumb - 12. * scale, edge);
        }
    }
}
