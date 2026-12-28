//! Effort selector used by the actual model menu and by its settings preview.
use super::*;
use crate::settings::{EffortLevel, EffortStyle};
use crate::ui::motion::{Fill, GlideFill, PICKER_EASE, Tween};
use gpui::{
    Animation, AnimationExt, Empty, Hsla, KeyDownEvent, PathBuilder, canvas, linear_color_stop,
    linear_gradient, point, relative,
};
use std::{
    cell::Cell,
    f32::consts::TAU,
    time::{Duration, Instant},
};

const LEVELS: [EffortLevel; 4] = [
    EffortLevel::Low,
    EffortLevel::Medium,
    EffortLevel::High,
    EffortLevel::Max,
];
const STYLES: [EffortStyle; 5] = [
    EffortStyle::Dial,
    EffortStyle::Vernier,
    EffortStyle::Spectrum,
    EffortStyle::Wave,
    EffortStyle::Classic,
];

fn rank(index: usize, count: usize) -> usize {
    if index >= count {
        return 0;
    }
    if count == 1 {
        return 2;
    }
    let ratio = index as f32 / (count - 1) as f32;
    if ratio <= 0.05 {
        0
    } else if ratio <= 0.45 {
        1
    } else if ratio <= 0.8 {
        2
    } else {
        3
    }
}

pub(crate) fn effort_glow(t: Theme, enabled: bool, index: usize, count: usize) -> Div {
    let rank = rank(index, count);
    if !enabled || rank == 0 {
        return div().absolute();
    }
    let blue = t.c("effort-wave-blue");
    let violet = t.c("effort-wave-violet");
    let intensity = [0., 0.22, 0.28, 0.36][rank];
    let glow = row()
        .absolute()
        .bottom(px(-20.))
        .left(relative(0.14))
        .w(relative(0.72))
        .h(px(26.))
        .rounded_full()
        .shadow(vec![
            BoxShadow::new(px(-12.), px(0.), blue.opacity(intensity)).blur_radius(px(34.)),
            BoxShadow::new(
                px(20.),
                px(0.),
                violet.opacity(if rank > 1 { intensity * 0.85 } else { 0. }),
            )
            .blur_radius(px(31.)),
        ]);
    if t.reduce_motion {
        return glow;
    }
    div().absolute().inset_0().child(
        glow.with_animation(
            "effort-glow",
            Animation::new(Duration::from_secs(6))
                .repeat_synced()
                .with_steps(90),
            |el, phase| el.opacity(0.88 + (phase * TAU).sin() * 0.12),
        ),
    )
}

fn ruler(t: Theme, active: usize, count: usize, miniature: bool) -> Div {
    let divisions = (count.saturating_sub(1) * 4).max(4);
    let stop = (active as f32 + 0.5) / count.max(1) as f32;
    row()
        .h(px(if miniature { 8. } else { 10. }))
        .px(px(5.))
        .items_end()
        .justify_between()
        .children((0..=divisions).map(|i| {
            let x = i as f32 / divisions as f32;
            let major = i % 4 == 0;
            let lit = if miniature { i < divisions } else { x <= stop };
            div()
                .w(px(if major { 1.4 } else { 1. }))
                .h(px((if major { 5.2 } else { 3.2 }) + 2.4 * x))
                .rounded_full()
                .bg(if lit {
                    t.c("effort-accent")
                } else {
                    t.c("dial-tick")
                })
                .opacity(if !lit {
                    0.45
                } else if major {
                    1.
                } else {
                    0.72
                })
        }))
}

fn waves(t: Theme, index: usize, count: usize) -> Div {
    let rank = rank(index, count);
    let center = (index as f32 + 0.5) / count.max(1) as f32;
    let draw = move |phase: f32| {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let w = bounds.size.width.as_f32();
                let h = bounds.size.height.as_f32();
                if w <= 1. || h <= 1. {
                    return;
                }
                let steps = w.ceil() as usize;
                for (color, thickness, offset) in [
                    (t.c("effort-wave-line"), 0.8, 0.),
                    (t.c("effort-wave-violet").opacity(0.78), 1.05, -1.),
                    (t.c("effort-wave-blue"), 1.4, 1.),
                ] {
                    let mut path = PathBuilder::stroke(px(thickness));
                    for i in 0..=steps {
                        let x = i as f32 / steps as f32;
                        let envelope = (-(x - center).powi(2) * 52.).exp() * 0.8 + 0.16;
                        let oscillation =
                            ((x * (1.5 + rank as f32 * 0.66) + phase * offset) * TAU).sin();
                        let amplitude =
                            offset * oscillation * envelope * (0.22 + 0.07 * rank as f32);
                        let pos = point(
                            bounds.left() + px(w * x),
                            bounds.top() + px(h * (0.5 + amplitude)),
                        );
                        if i == 0 {
                            path.move_to(pos);
                        } else {
                            path.line_to(pos);
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size_full()
    };
    let chamber = div().w_full().h(px(21.));
    if t.reduce_motion {
        return chamber.child(draw(0.));
    }
    chamber.child(
        div().size_full().with_animation(
            "effort-wave",
            Animation::new(Duration::from_secs(3))
                .repeat_synced()
                .with_steps(90),
            move |el, phase| el.child(draw(phase)),
        ),
    )
}

fn spectrum(t: Theme, rank: usize) -> Div {
    let blue = t.c("effort-wave-blue");
    let violet = t.c("effort-wave-violet");
    let track = row().h_full().rounded(px(4.5)).overflow_hidden();
    let gradient = |start, end| {
        linear_gradient(
            90.,
            linear_color_stop(start, 0.),
            linear_color_stop(end, 1.),
        )
    };
    let (start, midpoint, end) = match (rank, t.dark) {
        (1, false) => (0.03, 0., 0.13),
        (1, true) => (0.04, 0., 0.16),
        (2, false) => (0.05, 0., 0.20),
        (2, true) => (0.06, 0., 0.24),
        (3, false) => (0.04, 0.15, 0.19),
        (3, true) => (0.05, 0.18, 0.24),
        _ => return track,
    };
    if rank < 3 {
        return track.bg(gradient(blue.opacity(start), blue.opacity(end)));
    }
    track
        .child(
            div()
                .h_full()
                .w(relative(0.62))
                .bg(gradient(blue.opacity(start), blue.opacity(midpoint))),
        )
        .child(
            div()
                .h_full()
                .flex_1()
                .bg(gradient(blue.opacity(midpoint), violet.opacity(end))),
        )
}

pub(crate) struct EffortOptions<'a> {
    pub id: &'static str,
    pub label: &'static str,
    pub levels: &'a [&'a str],
    pub active: usize,
    pub disabled: bool,
    pub pending: bool,
    pub expanded: bool,
}

#[derive(Clone, Copy)]
struct Scrub(&'static str);

#[derive(IntoElement)]
struct Dial {
    expanded: bool,
    title: Div,
    compact: Stateful<Div>,
    track: Div,
    t: Theme,
}

impl RenderOnce for Dial {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let now = Instant::now();
        let target = [if self.expanded { 1. } else { 0. }];
        let state =
            window.use_keyed_state("effort-dial", cx, |_, _| Cell::new(Tween::new(target, now)));
        let mut tween = state.read(cx).get();
        let ([p], moving) = tween.sample(target, now, 280., PICKER_EASE, self.t.reduce_motion);
        state.read(cx).set(tween);
        if moving {
            window.request_animation_frame();
        }
        // Preserve the measured compact word as the minimum capsule width.
        // Only the free space moves between the label and the capsule.
        row()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.title.flex_grow(1. - p).opacity((1. - p * 1.6).max(0.)))
            .child(
                row()
                    .relative()
                    .flex_grow(p)
                    .min_w_0()
                    .h_full()
                    .bg(self.t.c("composer-chip"))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .child(self.compact.opacity((1. - p * 2.).max(0.)))
                    .when(self.expanded || moving, |d| {
                        d.child(
                            self.track
                                .absolute()
                                .inset_0()
                                .opacity(((p - 0.28) / 0.72).clamp(0., 1.)),
                        )
                    }),
            )
    }
}

pub(crate) fn setting_row_label(t: Theme, label: &'static str, color: Hsla) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(t.ui))
        .font_weight(FontWeight::NORMAL)
        .text_color(color)
        .child(label)
}

pub(crate) fn effort_control(
    t: Theme,
    style: EffortStyle,
    options: EffortOptions<'_>,
    cx: &mut Context<Workbench>,
    on_pick: impl Fn(&mut Workbench, usize, &mut Window, &mut Context<Workbench>) + Copy + 'static,
    on_expand: impl Fn(&mut Workbench, &mut Context<Workbench>) + Copy + 'static,
) -> Stateful<Div> {
    let EffortOptions {
        id,
        label,
        levels,
        active,
        disabled,
        pending,
        expanded,
    } = options;
    let count = levels.len();
    let level = levels.get(active).copied().unwrap_or("");
    let rank = rank(active, count);
    let accent = if rank == 3 {
        t.c("effort-violet")
    } else {
        t.c("effort-accent")
    };
    let morph = style == EffortStyle::Dial;
    let title = setting_row_label(t, label, t.c("text-primary"));
    let mut group = crate::ui::test_target(col(), id)
        .id(id)
        .aria_label(label)
        .w_full()
        .flex_none()
        .px(px(8.))
        .py(px(if morph { 4. } else { 5. }))
        .gap(px(5.))
        .when(disabled, |el| el.opacity(0.5));
    let thumb = GlideFill::default();
    let border = if style == EffortStyle::Spectrum && rank > 1 {
        accent.opacity(0.46)
    } else {
        t.c("composer-line-strong")
    };
    let mut track = row()
        .relative()
        .h(px(if morph { 24. } else { 28. }))
        .p(px(2.))
        .gap(px(1.))
        .rounded(px(7.))
        .bg(if morph {
            gpui::transparent_black()
        } else if style == EffortStyle::Classic {
            t.c("composer-chip")
        } else {
            t.c("effort-well")
        });
    if style == EffortStyle::Spectrum && rank > 0 && count > 0 {
        track = track.child(
            row()
                .absolute()
                .inset(px(2.))
                .child(spectrum(t, rank).w(relative((active + 1) as f32 / count as f32))),
        );
    }
    track = track.child(thumb.layer(Fill::Thumb(border), t));
    for (index, &name) in levels.iter().enumerate() {
        let checked = index == active;
        let color = if checked && pending {
            t.c("control-on")
        } else if checked && rank == 3 && style != EffortStyle::Classic {
            accent
        } else if checked {
            t.c("composer-strong")
        } else {
            t.c("composer-text")
        };
        let button = row()
            .id((id, index))
            .role(Role::RadioButton)
            .aria_label(name.to_owned())
            .aria_toggled(checked.into())
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_center()
            .px(px(2.))
            .rounded(px(5.))
            .text_size(px(if morph { 11.5 } else { 12. }))
            .text_color(color)
            .font_weight(crate::ui::text_medium(name))
            .when(checked, |el| {
                el.child(thumb.target())
                    .when(style == EffortStyle::Vernier, |el| {
                        el.relative().child(
                            div()
                                .absolute()
                                .bottom(px(-1.))
                                .w(px(12.))
                                .h(px(2.))
                                .rounded_full()
                                .bg(accent),
                        )
                    })
            })
            .when(!disabled && (!morph || expanded), |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.text_color(t.c("composer-strong")))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                    .on_drag(Scrub(id), |_, _, _, cx| cx.new(|_| Empty))
                    .drag_over::<Scrub>(move |style, source, _, _| {
                        if source.0 == id {
                            style.bg(t.c("control-on-tint"))
                        } else {
                            style
                        }
                    })
                    .on_drop(cx.listener(move |this, source: &Scrub, window, cx| {
                        if source.0 == id && index != active {
                            on_pick(this, index, window, cx);
                        }
                    }))
                    .on_click(
                        cx.listener(move |this, _, window, cx| on_pick(this, index, window, cx)),
                    )
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let next = match event.keystroke.key.as_str() {
                            "left" | "up" => (index + count - 1) % count,
                            "right" | "down" => (index + 1) % count,
                            "home" => 0,
                            "end" => count - 1,
                            _ => return,
                        };
                        cx.stop_propagation();
                        on_pick(this, next, window, cx);
                    }))
            })
            .child(div().min_w_0().truncate().child(name.to_owned()));
        track = track.child(button);
    }
    if morph {
        let line = row().gap(px(10.)).h(px(24.)).child(
            row()
                .w(px(20.))
                .h(px(20.))
                .flex_shrink_0()
                .justify_center()
                .child(icon(
                    "BulbIcon",
                    16.,
                    t.c(if expanded {
                        "text-primary"
                    } else {
                        "icon-default"
                    }),
                )),
        );
        let compact = row()
            .id("effort-compact")
            .h(px(24.))
            .pl(px(5.))
            .pr(px(8.))
            .gap(px(3.))
            .when(!expanded, |el| {
                el.role(Role::Button).aria_label(format!("{label} {level}"))
            })
            .when(!expanded && !disabled, |el| {
                el.cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(move |this, _, _, cx| on_expand(this, cx)))
            })
            .child(icon("ArrowLeft01Icon", 12., t.c("composer-muted")))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(crate::ui::text_medium(level))
                    .text_color(t.c("composer-text"))
                    .child(level.to_owned()),
            );
        let title = if id == "live-effort-row" {
            crate::ui::test_target(title, "live-effort-label")
        } else {
            title
        };
        return group.child(line.child(Dial {
            expanded,
            title,
            compact,
            track,
            t,
        }));
    }
    let mut head = row()
        .min_h(px(17.))
        .gap(px(6.))
        .text_color(accent)
        .text_size(px(11.))
        .font_weight(crate::ui::ui_medium(t))
        .child(title);
    match style {
        EffortStyle::Vernier => {
            head = head
                .child(format!("{}/{count}", active + 1))
                .child(row().gap(px(2.)).children((0..count).map(|i| {
                    div().w(px(3.)).h(px(7.)).rounded_full().bg(if i <= active {
                        accent
                    } else {
                        t.c("dial-tick")
                    })
                })));
        }
        EffortStyle::Spectrum => {
            head = head.child(level.to_owned());
        }
        EffortStyle::Wave => {
            head = head
                .child(div().size(px(5.)).rounded_full().bg(accent))
                .child(format!("{}×", rank + 1));
        }
        _ => {}
    }
    group = group.child(head);
    if style == EffortStyle::Wave {
        group = group.child(waves(t, active, count));
    }
    group = group.child(track);
    if style == EffortStyle::Vernier {
        group = group.child(ruler(t, active, count, false));
    }
    group
}

fn harmonic_thumbnail(t: Theme) -> Div {
    // The miniature uses a fixed pair of quadratic paths, independently of
    // the live oscillator and its current phase.
    div().w_full().h(px(18.)).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let at = |x: f32, y: f32| {
                    point(
                        bounds.left() + px((x - 6.) * bounds.size.width.as_f32() / 96.),
                        bounds.top() + px(y),
                    )
                };
                let mut base = PathBuilder::stroke(px(0.8));
                base.move_to(at(8., 12.));
                base.line_to(at(100., 12.));
                if let Ok(path) = base.build() {
                    window.paint_path(path, t.c("composer-line-strong"));
                }
                for (color, weight, segments) in [
                    (
                        t.c("effort-accent"),
                        1.4,
                        [
                            (24., 12., 38., 10.),
                            (52., 8., 68., 15.),
                            (84., 22., 88., 5.),
                            (92., -12., 100., 12.),
                        ],
                    ),
                    (
                        t.c("effort-violet").opacity(0.72),
                        1.05,
                        [
                            (28., 12., 46., 14.),
                            (64., 16., 74., 7.),
                            (84., -2., 90., 17.),
                            (96., 36., 100., 12.),
                        ],
                    ),
                ] {
                    let mut wave = PathBuilder::stroke(px(weight));
                    wave.move_to(at(8., 12.));
                    for (x1, y1, x2, y2) in segments {
                        wave.curve_to(at(x2, y2), at(x1, y1));
                    }
                    if let Ok(path) = wave.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size_full(),
    )
}

fn thumbnail(t: Theme, style: EffortStyle) -> Div {
    let stage = row()
        .h(px(44.))
        .w_full()
        .px(px(8.))
        .justify_center()
        .rounded(px(8.))
        .border(px(0.5))
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"));
    let dot = || {
        div()
            .w(px(11.))
            .h(px(3.))
            .rounded_full()
            .bg(t.c("shell-ink").opacity(0.7))
    };
    let line = || {
        div()
            .w(px(24.))
            .h(px(3.))
            .rounded_full()
            .bg(t.c("composer-line-strong"))
    };
    let pill = |width| {
        row()
            .w(px(width))
            .h(px(13.))
            .justify_center()
            .rounded(px(4.))
            .bg(t.c("composer-thumb"))
            .border(px(0.5))
            .border_color(t.c("composer-line-strong"))
    };
    let mut sample = col().w(px(104.)).max_w_full().gap(px(3.));
    match style {
        EffortStyle::Dial => {
            sample = sample.child(
                row()
                    .h(px(24.))
                    .bg(t.c("shell-card"))
                    .border(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .rounded(px(6.))
                    .px(px(5.))
                    .gap(px(5.))
                    .child(icon("BulbIcon", 13., t.c("composer-muted")))
                    .child(line())
                    .child(div().flex_1())
                    .child(
                        pill(30.)
                            .h(px(15.))
                            .bg(t.c("shell-hover"))
                            .border_0()
                            .gap(px(3.))
                            .child(icon("ArrowLeft01Icon", 9., t.c("composer-muted")))
                            .child(dot()),
                    ),
            )
        }
        EffortStyle::Spectrum => {
            sample = sample.child(
                row()
                    .relative()
                    .h(px(20.))
                    .p(px(2.))
                    .rounded(px(6.))
                    .bg(t.c("effort-well"))
                    .justify_end()
                    .child(
                        row()
                            .absolute()
                            .inset(px(2.))
                            .child(spectrum(t, 3).w_full()),
                    )
                    .child(
                        pill(28.)
                            .h(px(16.))
                            .border_color(t.c("effort-violet").opacity(if t.dark {
                                0.52
                            } else {
                                0.46
                            }))
                            .child(dot()),
                    ),
            )
        }
        EffortStyle::Vernier => {
            sample = sample
                .w(px(100.))
                .gap(px(2.))
                .child(
                    row()
                        .h(px(14.))
                        .justify_end()
                        .pr(px(2.))
                        .rounded(px(4.5))
                        .bg(t.c("effort-well"))
                        .child(
                            pill(25.).h(px(11.)).relative().child(
                                div()
                                    .absolute()
                                    .bottom(px(-1.5))
                                    .w(px(8.))
                                    .h(px(2.))
                                    .rounded_full()
                                    .bg(t.c("effort-accent")),
                            ),
                        ),
                )
                .child(ruler(t, 3, 4, true));
        }
        EffortStyle::Wave => {
            sample = sample
                .w(px(96.))
                .gap(px(1.))
                .pb(px(3.))
                .child(harmonic_thumbnail(t))
                .child(
                    row()
                        .h(px(8.))
                        .pr(px(1.5))
                        .justify_end()
                        .rounded(px(3.5))
                        .bg(t.c("effort-well"))
                        .child(pill(24.5).h(px(6.)).rounded(px(2.5))),
                );
        }
        EffortStyle::Classic => {
            sample = sample
                .w(px(96.))
                .gap(px(4.))
                .child(line().w(px(32.)).ml(px(2.)))
                .child(
                    row()
                        .h(px(13.))
                        .pr(px(2.))
                        .justify_end()
                        .rounded(px(4.5))
                        .bg(t.c("shell-hover"))
                        .child(pill(24.).h(px(10.)).rounded(px(3.5))),
                );
        }
    }
    stage.child(sample)
}

fn preview_effort_levels(t: Theme, translated: bool) -> [&'static str; 4] {
    if translated && t.zh {
        ["低", "中", "高", "最高"]
    } else {
        ["Low", "Medium", "High", "Max"]
    }
}

fn scene(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let fast = this.settings.appearance.preview_fast;
    let style = this.settings.effort_style;
    let active = this.settings.effort_preview as usize;
    let levels = preview_effort_levels(t, this.settings.effort_translated);
    let model = t.setting("appearance.effortStyle.previewModel");
    let meters = row()
        .items_end()
        .gap(px(6.))
        .children([4, 5, 4].map(|filled| {
            row().w(px(34.)).gap(px(1.5)).children((0..5).map(move |i| {
                div().flex_1().h(px(3.5)).rounded(px(1.)).bg(if i < filled {
                    t.c("control-on")
                } else {
                    t.c("composer-line-strong")
                })
            }))
        }));
    let model_row = row()
        .min_h(px(40.))
        .px(px(8.))
        .py(px(4.))
        .gap(px(10.))
        .rounded(px(6.))
        .bg(t.c("composer-chip"))
        .child(row().w(px(18.)).justify_center().child(icon(
            "SparklesIcon",
            15.,
            t.c("control-on"),
        )))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    row()
                        .gap(px(4.))
                        .line_height(px(18.))
                        .text_size(px(t.ui))
                        .font_weight(crate::ui::text_medium(model))
                        .text_color(t.c("composer-strong"))
                        .child(model)
                        .child(icon("Tick02Icon", 12., t.c("control-on"))),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .text_color(t.c("composer-text"))
                        .child(t.setting("appearance.effortStyle.previewModelDesc")),
                ),
        )
        .child(meters);
    let options = EffortOptions {
        id: "effort-preview",
        label: t.setting("appearance.effortStyle.previewEffortLabel"),
        levels: &levels,
        active,
        disabled: false,
        pending: false,
        expanded: this.settings.appearance.preview_expanded,
    };
    let control = effort_control(
        t,
        style,
        options,
        cx,
        |this, i, _, cx| {
            this.settings.effort_preview = LEVELS[i];
            cx.notify();
        },
        |this, cx| {
            this.settings.appearance.preview_expanded = true;
            cx.notify();
        },
    )
    .on_hover(cx.listener(|this, hovered, _, cx| {
        this.settings.appearance.preview_expanded = *hovered;
        cx.notify();
    }));
    let fast_label = t.setting("appearance.effortStyle.previewFastMode");
    let fast_row = row()
        .id("effort-preview-fast")
        .role(Role::Switch)
        .aria_label(fast_label)
        .aria_toggled(fast.into())
        .h(px(30.))
        .px(px(8.))
        .gap(px(10.))
        .rounded(px(6.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .hover(|s| s.bg(t.c("composer-chip")))
        .focus_visible(|s| s.bg(t.c("control-on-tint")))
        .on_click(cx.listener(|this, _, _, cx| {
            this.settings.appearance.preview_fast = !this.settings.appearance.preview_fast;
            cx.notify();
        }))
        .child(
            row()
                .w(px(20.))
                .h(px(20.))
                .flex_shrink_0()
                .justify_center()
                .child(icon(
                    "FlashIcon",
                    16.,
                    if fast {
                        t.c("control-on")
                    } else {
                        t.c("icon-default")
                    },
                )),
        )
        .child(setting_row_label(t, fast_label, t.c("text-primary")))
        .child(
            row()
                .w(px(26.))
                .h(px(16.))
                .p(px(2.))
                .rounded(px(5.))
                .bg(if fast {
                    t.c("control-on")
                } else {
                    t.c("composer-line-strong")
                })
                .when(fast, |el| el.justify_end())
                .child(
                    div()
                        .size(px(12.))
                        .rounded(px(3.))
                        .bg(t.c("composer-thumb"))
                        .shadow(vec![super::super::controls::css_shadow(
                            1.,
                            2.,
                            t.c("canvas-ink").opacity(0.2),
                        )]),
                ),
        );
    let panel = col()
        .relative()
        .w_full()
        .overflow_hidden()
        .p(px(4.))
        .rounded(px(10.))
        .bg(t.c("shell-card"))
        .shadow(vec![
            BoxShadow::new(px(0.), px(0.), t.c("border-default")).spread_radius(px(0.5)),
            super::super::controls::css_shadow(14., 24., t.c("canvas-ink").opacity(0.14)),
            super::super::controls::css_shadow(3., 8., t.c("canvas-ink").opacity(0.06)),
        ])
        .child(effort_glow(t, this.settings.effort_ambient_glow, active, 4))
        .child(model_row)
        .child(
            col()
                .mt(px(4.))
                .mx(px(-4.))
                .px(px(4.))
                .pt(px(3.))
                .border_t(px(0.5))
                .border_color(t.c("composer-line"))
                .child(control)
                .child(fast_row),
        );
    let trigger = row()
        .h(px(28.))
        .px(px(8.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(t.c("shell-card"))
        .text_size(px(12.5))
        .text_color(t.c("composer-strong"))
        .shadow(card_shadows(t, false))
        .child(icon("SparklesIcon", 14., t.c("control-on")))
        .child(
            div()
                .font_weight(crate::ui::text_medium(model))
                .text_size(px(12.5))
                .child(model),
        )
        .when(fast, |el| {
            el.child(icon("FlashIcon", 11., t.c("effort-accent")))
        })
        .child(
            div()
                .text_color(t.c("composer-muted"))
                .child(levels[active]),
        )
        .child(icon("ArrowDown01Icon", 12., t.c("composer-muted")));
    col()
        .items_center()
        .gap(px(10.))
        .px(px(14.))
        .pt(px(12.))
        .pb(px(14.))
        .rounded(px(12.))
        .bg(t.c("bg-subtle"))
        .border(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(
            row().w_full().justify_end().child(
                div()
                    .px(px(8.))
                    .py(px(1.))
                    .rounded_full()
                    .border(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("shell-card"))
                    .line_height(px(15.))
                    .text_size(px(10.5))
                    .font_weight(crate::ui::ui_medium(t))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("appearance.effortStyle.previewBadge")),
            ),
        )
        .child(
            col()
                .w(px(364.))
                .max_w_full()
                .gap(px(8.))
                .items_end()
                .child(panel)
                .child(trigger),
        )
}

pub(super) fn preview(this: &Workbench, columns: usize, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let tiles = tile_grid(&STYLES, columns, |style| {
        let key = match style {
            EffortStyle::Dial => "morph",
            EffortStyle::Vernier => "vernier",
            EffortStyle::Spectrum => "spectrum",
            EffortStyle::Wave => "harmonic",
            EffortStyle::Classic => "classic",
        };
        let selected = style == this.settings.effort_style;
        let label = t.setting(&format!("appearance.effortStyle.options.{key}"));
        let subtitle = t.setting(&format!("appearance.effortStyle.subtitles.{key}"));
        let badge =
            (style == EffortStyle::Dial).then(|| t.setting("appearance.effortStyle.defaultBadge"));
        tile(t, ("effort-style", style as usize), label, selected)
            .child(thumbnail(t, style))
            .child(tile_label(t, label, selected, badge))
            .child(
                div()
                    .text_center()
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .text_color(t.c("shell-muted"))
                    .child(subtitle),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings.effort_style = style;
                this.sync_live_settings(cx);
                cx.notify();
            }))
    });
    let id = "appearance-effort-style";
    let group = col()
        .id(id)
        .mt(px(12.))
        .gap(px(10.))
        .child(scene(this, cx))
        .child(tiles);
    col()
        .child(state.apply(group, id, t, true, t.setting("appearance.effortStyle.name")))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-effort-glow",
                    state,
                    true,
                    t.setting("appearance.effortGlow.name"),
                    Some(t.setting("appearance.effortGlow.description")),
                    switch_btn(
                        t,
                        "sw-effort-glow",
                        this.settings.effort_ambient_glow,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.effort_ambient_glow = !this.settings.effort_ambient_glow;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "appearance-effort-translated",
                    state,
                    false,
                    t.setting("appearance.effortTranslated.name"),
                    Some(t.setting("appearance.effortTranslated.description")),
                    switch_btn(
                        t,
                        "sw-effort-translated",
                        this.settings.effort_translated,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.effort_translated = !this.settings.effort_translated;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rank_is_normalized_for_each_model() {
        assert_eq!([0, 1, 2, 3].map(|i| rank(i, 4)), [0, 1, 2, 3]);
        assert_eq!([0, 1, 2].map(|i| rank(i, 3)), [0, 2, 3]);
        assert_eq!(rank(0, 1), 2);
        assert_eq!(rank(0, 0), 0);
        assert_eq!(rank(4, 4), 0);
    }

    #[test]
    fn preview_effort_levels_follow_language_and_translation_setting() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            preview_effort_levels(en, false),
            ["Low", "Medium", "High", "Max"]
        );
        assert_eq!(
            preview_effort_levels(en, true),
            ["Low", "Medium", "High", "Max"]
        );
        assert_eq!(
            preview_effort_levels(zh, false),
            ["Low", "Medium", "High", "Max"]
        );
        assert_eq!(preview_effort_levels(zh, true), ["低", "中", "高", "最高"]);
    }

    #[test]
    fn setting_row_label_follows_ui_size_with_normal_weight() {
        for ui in [12., 13., 15., 16.] {
            let t = Theme {
                dark: false,
                zh: true,
                ui,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            let mut label = setting_row_label(t, "思考强度", t.c("text-primary"));
            let text = &label.style().text;
            assert_eq!(text.font_size, Some(gpui::AbsoluteLength::Pixels(px(ui))));
            assert_eq!(text.font_weight, Some(FontWeight::NORMAL));
        }
    }
}
