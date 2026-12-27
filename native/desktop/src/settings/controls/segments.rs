use super::{button, css_shadow};
use crate::{
    Workbench,
    ui::{Theme, motion::Tween, row},
};
use gpui::{
    App, Bounds, Context, Div, ElementId, Hsla, MouseButton, Pixels, RenderOnce, Stateful, Window,
    canvas, point, prelude::*, px, quad, size,
};
use std::{cell::Cell, rc::Rc, time::Instant};

const EASE: [f32; 4] = [0.25, 0.9, 0.3, 1.];

fn destination(key: &str, current: usize, enabled: &[bool]) -> Option<usize> {
    let count = enabled.len();
    let forward = match key {
        "home" => return enabled.iter().position(|&v| v),
        "end" => return enabled.iter().rposition(|&v| v),
        "left" | "up" => false,
        "right" | "down" => true,
        _ => return None,
    };
    (1..=count)
        .map(|delta| (current + if forward { delta } else { count - delta }) % count)
        .find(|&i| enabled[i])
}

#[derive(Clone, Copy)]
struct Slide {
    edges: [Tween<1>; 2],
    target: [f32; 2],
    durations: [f32; 2],
    scale: Tween<1>,
    width: Pixels,
}

impl Slide {
    fn new(target: [f32; 2], width: Pixels, now: Instant) -> Self {
        Self {
            edges: target.map(|x| Tween::new([x], now)),
            target,
            durations: [200.; 2],
            scale: Tween::new([1.], now),
            width,
        }
    }

    fn frame(
        &mut self,
        target: [f32; 2],
        width: Pixels,
        pressed: bool,
        now: Instant,
        reduced: bool,
    ) -> ([f32; 2], f32, bool) {
        if target != self.target {
            self.durations = if target[0] > self.target[0] {
                [220., 160.]
            } else {
                [160., 220.]
            };
            self.target = target;
        }
        let snap = reduced || self.width != width;
        self.width = width;
        let ([scale], mut moving) =
            self.scale
                .sample([if pressed { 0.97 } else { 1. }], now, 120., EASE, reduced);
        let edges = std::array::from_fn(|i| {
            let ([edge], busy) =
                self.edges[i].sample([target[i]], now, self.durations[i], EASE, snap);
            moving |= busy;
            edge
        });
        (edges, scale, moving)
    }
}

type Choose = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
struct Segments {
    id: &'static str,
    track: Div,
    buttons: Vec<Stateful<Div>>,
    enabled: Rc<[bool]>,
    active: Option<usize>,
    choose: Choose,
    reduced: bool,
    radius: Pixels,
    colors: [Hsla; 3],
}

impl RenderOnce for Segments {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            track,
            buttons,
            enabled,
            active,
            choose,
            reduced,
            radius,
            colors,
        } = self;
        let state = window.use_keyed_state(
            (ElementId::from((id, buttons.len())), "segments"),
            cx,
            |_, cx| {
                let handles: Vec<_> = (0..buttons.len()).map(|_| cx.focus_handle()).collect();
                (handles, Rc::new(Cell::new(None::<(Option<Pixels>, usize)>)))
            },
        );
        let (handles, press) = state.read(cx).clone();
        let tab = active
            .filter(|&i| enabled[i])
            .or_else(|| enabled.iter().position(|&v| v));
        let target = Rc::new(Cell::<Option<Bounds<Pixels>>>::default());
        let rect = target.clone();
        let held = press.clone();
        let pill = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let Some(item) = rect.get() else { return };
                let goal = [
                    (item.left() - bounds.left()).as_f32(),
                    (item.right() - bounds.left()).as_f32(),
                ];
                let now = Instant::now();
                let state = window.use_keyed_state("setting-pill", cx, |_, _| {
                    Cell::new(Slide::new(goal, bounds.size.width, now))
                });
                let mut slide = state.read(cx).get();
                let ([l, r], scale, moving) =
                    slide.frame(goal, bounds.size.width, held.get().is_some(), now, reduced);
                state.read(cx).set(slide);
                if moving {
                    window.request_animation_frame();
                }
                let w = px((r - l).max(0.));
                let h = item.size.height;
                let pill = Bounds::new(
                    point(
                        bounds.left() + px(l) + w * (1. - scale) * 0.5,
                        item.top() + h * (1. - scale) * 0.5,
                    ),
                    size(w * scale, h * scale),
                );
                let [fill, border, shadow] = colors;
                window.paint_drop_shadows(pill, radius.into(), &[css_shadow(1., 2., shadow)]);
                window.paint_quad(quad(
                    pill,
                    radius,
                    fill,
                    px(0.5),
                    border,
                    Default::default(),
                ));
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target(&format!("segment-{id}-pill"), pill);
            },
        )
        .absolute()
        .inset_0();

        let mut track = track
            .child(pill)
            .on_children_prepainted(move |rects, _, _| {
                target.set(active.and_then(|i| rects.get(i + 1).copied()));
                #[cfg(feature = "visual-tests")]
                for (i, bounds) in rects.iter().skip(1).enumerate() {
                    crate::visual_tests::record_target(&format!("segment-{id}-{i}"), *bounds);
                }
            });
        for (i, button) in buttons.into_iter().enumerate() {
            if !enabled[i] {
                track = track.child(button);
                continue;
            }
            let down = press.clone();
            let drag = press.clone();
            let press_pick = choose.clone();
            let drag_pick = choose.clone();
            let click = choose.clone();
            // GPUI reads tab eligibility from the explicit handle when tracking focus.
            let focus = handles[i].clone().tab_stop(tab == Some(i));
            track = track.child(
                button
                    .track_focus(&focus)
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        if window.last_input_was_touch() {
                            return;
                        }
                        down.set(Some((Some(event.position.x), i)));
                        if active != Some(i) {
                            press_pick(&i, window, cx);
                        }
                        window.refresh();
                    })
                    .on_mouse_move(move |event, window, cx| {
                        let Some((start, last)) = drag.get() else {
                            return;
                        };
                        if !event.dragging()
                            || i == last
                            || start.is_some_and(|x| (event.position.x - x).abs() < px(3.))
                        {
                            return;
                        }
                        drag.set(Some((None, i)));
                        focus.focus(window, cx);
                        if active != Some(i) {
                            drag_pick(&i, window, cx);
                        }
                    })
                    .on_click(move |ev, window, cx| {
                        if active != Some(i)
                            && (window.last_input_was_touch()
                                || matches!(ev, gpui::ClickEvent::Keyboard(_)))
                        {
                            click(&i, window, cx);
                        }
                    }),
            );
        }
        let outside = press.clone();
        track
            .id((ElementId::from(id), "radio"))
            .role(gpui::Role::RadioGroup)
            .on_mouse_up(MouseButton::Left, move |_, window, _| {
                if press.take().is_some() {
                    window.refresh();
                }
            })
            .on_mouse_up_out(MouseButton::Left, move |_, window, _| {
                if outside.take().is_some() {
                    window.refresh();
                }
            })
            .on_key_down(move |event, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.control || key.modifiers.platform || key.modifiers.alt {
                    return;
                }
                let Some(i) = destination(&key.key, tab.unwrap_or(0), &enabled) else {
                    return;
                };
                window.prevent_default();
                cx.stop_propagation();
                handles[i].focus(window, cx);
                if active != Some(i) {
                    choose(&i, window, cx);
                }
            })
    }
}

pub(super) fn render<const SMALL: bool, V: Copy + Eq + 'static>(
    t: Theme,
    id: &'static str,
    current: V,
    options: &[(V, &str)],
    available: impl Fn(V) -> bool,
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    with_suffixes::<SMALL, _>(
        t,
        id,
        current,
        options.iter().map(|&(v, label)| (v, label, None)).collect(),
        available,
        cx,
        on_select,
    )
}

pub(crate) fn with_suffixes<const SMALL: bool, V: Copy + Eq + 'static>(
    t: Theme,
    id: &'static str,
    current: V,
    options: Vec<(V, &str, Option<Div>)>,
    available: impl Fn(V) -> bool,
    cx: &mut Context<Workbench>,
    on_select: impl Fn(&mut Workbench, V, &mut Window, &mut Context<Workbench>) + Copy + 'static,
) -> Div {
    let enabled: Rc<[bool]> = options.iter().map(|(v, _, _)| available(*v)).collect();
    let values: Vec<_> = options.iter().map(|(v, _, _)| *v).collect();
    let active = values.iter().position(|&v| v == current);
    let any_enabled = enabled.iter().any(|&v| v);
    let height = (if SMALL { 28. } else { 32. }) * t.ui_scale();
    let radius = px(super::super::themes::radius("radius-segment", 6.));
    let track = row()
        .relative()
        .min_w_0()
        .max_w_full()
        .when(!any_enabled, |d| d.opacity(0.45))
        .h(px(height))
        .p(px(2.))
        .rounded(px(super::super::themes::radius("radius-segments", 8.)))
        .bg(t.c("segment-track"))
        .shadow(vec![
            css_shadow(0., 0., t.c("segment-track-border"))
                .spread_radius(px(0.5))
                .inset(),
        ]);
    let buttons = options
        .into_iter()
        .enumerate()
        .map(|(i, (_, label, suffix))| {
            let selected = active == Some(i);
            let item = if enabled[i] {
                button(t, (id, i), label)
            } else {
                row()
                    .id((id, i))
                    .aria_label(label.to_owned())
                    .when(any_enabled, |s| s.opacity(0.45))
            };
            item.role(gpui::Role::RadioButton)
                .aria_toggled(selected.into())
                .h(px(height - 4.))
                .min_w_0()
                .px(px(if SMALL { 10. } else { 12. }))
                .rounded(radius)
                .justify_center()
                .text_size(px(t.ui))
                .line_height(px(20. * t.ui_scale()))
                .font_weight(crate::ui::text_medium(label))
                .text_color(t.c(if selected {
                    "segment-text-active"
                } else {
                    "segment-text"
                }))
                .when(enabled[i] && !selected, |s| {
                    s.hover(|h| h.text_color(t.c("shell-ink")))
                })
                .child(gpui::div().min_w_0().truncate().child(label.to_owned()))
                .when_some(suffix, |item, suffix| item.gap(px(5.)).child(suffix))
        })
        .collect();
    row().min_w_0().max_w_full().child(Segments {
        id,
        track,
        buttons,
        enabled,
        active,
        choose: Rc::new(
            cx.listener(move |this, &i: &usize, window, cx| on_select(this, values[i], window, cx)),
        ),
        radius,
        reduced: t.reduce_motion,
        colors: [
            t.c("segment-thumb"),
            t.c("segment-thumb-border"),
            t.c("canvas-ink").opacity(0.08),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn radio_keys_wrap_and_skip_unavailable_options() {
        let enabled = [false, true, false, true, false];
        for (key, expected) in [("home", 1), ("end", 3), ("left", 3), ("down", 3)] {
            assert_eq!(destination(key, 1, &enabled), Some(expected));
        }
        assert_eq!(destination("right", 3, &enabled), Some(1));
        assert_eq!(destination("up", 1, &[false, false]), None);
        assert_eq!(destination("right", 0, &[]), None);
    }

    #[test]
    fn leading_edge_moves_first_and_resizing_never_leaves_the_thumb_behind() {
        let start = Instant::now();
        let mut slide = Slide::new([2., 42.], px(100.), start);
        let goal = [42., 98.];
        slide.frame(goal, px(100.), true, start, false);
        let (edges, scale, moving) = slide.frame(
            goal,
            px(100.),
            true,
            start + Duration::from_millis(160),
            false,
        );
        assert!(moving && edges[0] < goal[0]);
        assert_eq!(edges[1], goal[1]);
        assert_eq!(scale, 0.97);
        let resized = slide.frame(
            [2., 80.],
            px(180.),
            false,
            start + Duration::from_millis(180),
            false,
        );
        assert_eq!(resized.0, [2., 80.]);
        assert_eq!(
            slide.frame(
                goal,
                px(180.),
                false,
                start + Duration::from_millis(181),
                true
            ),
            (goal, 1., false)
        );
    }
}
