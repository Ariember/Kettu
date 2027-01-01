//! Unified GPUI agent + model picker popover matching upstream Kettu's visual layout.
use super::model::{
    BodyView, DotTone, FlyoutLayout, FlyoutSide, HeaderTagTone, HeaderView, ModelRating,
    OptionsView, PickerContext, PickerLayout, PickerSide, RailItem, RectF, SessionSnapshot,
    SpeedTone, StateCard, StateCardAction, build_header, build_rail, classify_body,
    draft_model_label, model_display_name, model_mark, model_rating, partition_models,
    plan_header_meta, show_model_filter, speed_badge_tone, split_qualifier,
};
use crate::composer::model_line;
use crate::{
    Page, Workbench,
    composer::{
        ComposerMenu, inset_ring,
        models::{PickerHint, hover_index},
        popover_shadow,
    },
    host::live::{
        Choice, Live,
        options::{self, Group, Kind, Pick},
    },
    settings::SectionId,
    sidebar::agent_mark_color,
    ui::{
        Theme, col, icon,
        motion::{self, Fill, GlideFill, HoverPart},
        row,
    },
};
use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, Bounds, Context, CursorStyle, Div, FontWeight,
    Hsla, MouseButton, MouseDownEvent, Pixels, SharedString, Size, Stateful, anchored, deferred,
    div, point, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::cell::Cell;

#[derive(Clone, Copy)]
struct TriggerSnapshot {
    session_ix: usize,
    is_draft: bool,
    viewport_w: f32,
    viewport_h: f32,
    canvas_left: f32,
    canvas_right: f32,
    rect: RectF,
}

thread_local! {
    static TRIGGER_BOUNDS: Cell<Option<TriggerSnapshot>> = const { Cell::new(None) };
}

pub(super) fn record_trigger_bounds(
    session_ix: usize,
    is_draft: bool,
    viewport: Size<Pixels>,
    canvas: RectF,
    rect: Bounds<Pixels>,
) {
    if rect.size.width <= px(0.) || rect.size.height <= px(0.) {
        return;
    }
    TRIGGER_BOUNDS.set(Some(TriggerSnapshot {
        session_ix,
        is_draft,
        viewport_w: viewport.width.as_f32(),
        viewport_h: viewport.height.as_f32(),
        canvas_left: canvas.left,
        canvas_right: canvas.right,
        rect: RectF::new(
            rect.left().as_f32(),
            rect.top().as_f32(),
            rect.right().as_f32(),
            rect.bottom().as_f32(),
        ),
    }));
}

fn current_trigger_bounds(
    session_ix: usize,
    is_draft: bool,
    viewport: Size<Pixels>,
    canvas: RectF,
) -> Option<RectF> {
    let snap = TRIGGER_BOUNDS.get()?;
    let approx = |a: f32, b: f32| (a - b).abs() <= 1.0;
    (snap.session_ix == session_ix
        && snap.is_draft == is_draft
        && approx(snap.viewport_w, viewport.width.as_f32())
        && approx(snap.viewport_h, viewport.height.as_f32())
        && approx(snap.canvas_left, canvas.left)
        && approx(snap.canvas_right, canvas.right))
    .then_some(snap.rect)
}

pub(super) fn dot_color(tone: DotTone, t: Theme) -> Hsla {
    match tone {
        DotTone::Accent => t.c("control-on"),
        DotTone::Attention => t.c("attention-dot"),
        DotTone::Danger => t.c("danger"),
    }
}

fn segment_thumb_border(t: Theme) -> Hsla {
    t.c("composer-border")
        .opacity(if t.dark { 0.85 } else { 0.65 })
}

/// Three 5-segment capability meters (Speed / Quality / Cost) matching upstream `.ui-mdpc__bars`.
pub(in crate::composer) fn render_rating_bars(t: Theme, rating: ModelRating, lit: bool) -> Div {
    let levels = [rating.speed, rating.quality, rating.cost];
    let idle = t
        .c("text-primary")
        .opacity(if t.dark { 0.26 } else { 0.22 });
    let off = t
        .c("text-primary")
        .opacity(if t.dark { 0.09 } else { 0.085 });
    let accent = t.c("control-on");
    let meters = move |ms: f32| {
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                for (column, level) in levels.into_iter().enumerate() {
                    for segment in 0..5 {
                        let (color, height) = if segment >= level {
                            (off, 4.)
                        } else if !lit {
                            (idle, 4.)
                        } else {
                            let (light, height) = meter_segment(ms, column, segment);
                            (idle.blend(accent.opacity(light)), height)
                        };
                        let x = column as f32 * 48. + segment as f32 * 8.4;
                        let rect = Bounds::new(
                            point(bounds.left() + px(x), bounds.center().y - px(height * 0.5)),
                            gpui::size(px(6.4), px(height)),
                        );
                        window.paint_quad(gpui::fill(rect, color).corner_radii(px(1.)));
                    }
                }
            },
        )
        .size_full()
    };
    let bars = div().flex_shrink_0().w(px(136.)).h(px(4.));
    if !lit || t.reduce_motion {
        bars.child(meters(680.))
    } else {
        bars.child(div().size_full().with_animation(
            "rating-in",
            Animation::new(std::time::Duration::from_millis(680)),
            move |el, p| el.child(meters(p * 680.)),
        ))
    }
}

fn meter_segment(ms: f32, column: usize, segment: u8) -> (f32, f32) {
    use crate::shell::glide::bezier;
    let elapsed = ms - (column as f32 * 70. + segment as f32 * 45.);
    let light = bezier(elapsed / 180., [0.25, 0.1, 0.25, 1.]);
    let pulse = if elapsed < 162. {
        bezier(elapsed / 162., motion::PICKER_EASE)
    } else {
        1. - bezier((elapsed - 162.) / 198., motion::PICKER_EASE)
    };
    (light, 4. + 2.4 * pulse)
}

fn kbd_cap(t: Theme, label: &'static str, nudge_up: bool) -> Div {
    row()
        .min_w(px(20.))
        .h(px(20.))
        .px(px(5.))
        .when(nudge_up, |d| d.pb(px(1.5)))
        .justify_center()
        .rounded(px(5.))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .child(label)
}

struct RowStyle<'a> {
    key: &'static str,
    index: usize,
    min_height: f32,
    mark_name: &'static str,
    show_mark: bool,
    dimmed: bool,
    title: &'a str,
    whole: &'a str,
    subtitle: Option<&'a str>,
    rating: Option<ModelRating>,
    show_bars: bool,
    selected: bool,
    highlighted: bool,
    hovered: bool,
    lit: bool,
    pending: bool,
    disabled: bool,
}

fn model_tooltip(
    title: &str,
    subtitle: Option<&str>,
    rating: Option<ModelRating>,
    t: Theme,
) -> SharedString {
    let mut text = match subtitle {
        Some(sub) => format!("{title} ({sub})"),
        None => title.to_owned(),
    };
    if let Some(r) = rating {
        text.push_str(&format!(
            " · {} {}/5 · {} {}/5 · {} {}/5",
            t.tr("Speed", "速度"),
            r.speed,
            t.tr("Quality", "质量"),
            r.quality,
            t.tr("Cost", "费用"),
            r.cost,
        ));
    }
    SharedString::from(text)
}

fn model_row(
    t: Theme,
    style: RowStyle<'_>,
    fill: &GlideFill,
    cx: &Context<Workbench>,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    let index = style.index;
    let opacity = if style.disabled || style.dimmed {
        0.55_f32
    } else {
        1.
    };
    let active_bg = (style.highlighted || style.hovered) && !style.disabled;
    let tip = model_tooltip(style.whole, style.subtitle, style.rating, t);
    row()
        .when(style.index == 0, |d| {
            crate::ui::test_target(d, "picker-first")
        })
        .when(style.index == 1, |d| {
            crate::ui::test_target(d, "picker-second")
        })
        .id((style.key, style.index))
        .min_h(px(style.min_height))
        .w_full()
        .flex_shrink_0()
        .px(px(8.))
        .py(px(4.))
        .gap(px(10.))
        .rounded(px(6.))
        .aria_label(SharedString::new(style.whole))
        .aria_selected(style.selected)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .when(active_bg, |d| d.child(fill.target()))
        .when(style.highlighted && !style.disabled, |d| {
            d.shadow(inset_ring(t.c("focus-ring-color")))
        })
        .when(style.disabled, |d| d.role(gpui::Role::Group))
        .when(!style.disabled, |d| {
            d.on_hover(cx.listener(move |this, &over, _, cx| {
                let picker = &mut this.composer.model_picker;
                if over {
                    picker.hint = None;
                }
                hover_index(&mut picker.hovered_model, index, over, cx);
            }))
            .on_click(on_click)
            .cursor_pointer()
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
        })
        .when(style.show_mark, |d| {
            d.child(
                row()
                    .size(px(20.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(icon(
                        style.mark_name,
                        16.,
                        agent_mark_color(style.mark_name, t),
                    )),
            )
        })
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    row()
                        .min_w_0()
                        .gap(px(5.))
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(style.title.to_owned()),
                        )
                        .when(style.pending, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.))
                                    .h(px(16.))
                                    .rounded(px(4.))
                                    .bg(t.c("control-on-tint"))
                                    .text_size(px(10.5))
                                    .line_height(px(16.))
                                    .font_weight(crate::ui::ui_medium(t))
                                    .text_color(t.c("control-on"))
                                    .child(t.tr("Queued", "待切换")),
                            )
                        })
                        .when(style.selected, |d| {
                            d.child(div().flex_shrink_0().child(icon(
                                "Tick02Icon",
                                14.,
                                t.c("control-on"),
                            )))
                        }),
                )
                .when_some(style.subtitle, |d, sub| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(t.c("text-secondary"))
                            .child(sub.to_owned()),
                    )
                }),
        )
        .when(style.show_bars, |d| {
            d.when_some(style.rating, |d, r| {
                d.child(render_rating_bars(t, r, style.lit))
            })
        })
        .with_spring(
            ("model-emphasis", index),
            gpui::SpringAnimation::new(gpui::SpringConfig::new(1024., 64., 1.)).to(opacity),
            |row, alpha| row.opacity(alpha),
        )
        .into_any_element()
}

fn skeleton_rows(t: Theme, compact: bool) -> Div {
    let widths = if compact {
        [84., 112., 72.]
    } else {
        [96., 128., 80.]
    };
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .px(px(4.))
        .gap(px(2.))
        .children(widths.into_iter().map(|w| {
            col()
                .w_full()
                .min_h(px(44.))
                .px(px(8.))
                .py(px(8.))
                .gap(px(6.))
                .rounded(px(6.))
                .child(
                    div()
                        .h(px(11.))
                        .w(px(w))
                        .rounded(px(5.))
                        .bg(t.c("bg-selected")),
                )
                .child(
                    div()
                        .h(px(9.))
                        .w(px(w + 56.))
                        .rounded(px(4.))
                        .bg(t.c("bg-hover")),
                )
        }))
}

fn hint_banner(t: Theme, text: &'static str) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(10.))
        .py(px(3.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .whitespace_normal()
        .text_color(t.c("text-tertiary"))
        .child(text)
}

fn empty_match_row(t: Theme) -> Div {
    div()
        .w_full()
        .py(px(16.))
        .px(px(12.))
        .text_center()
        .text_size(px(12.))
        .text_color(t.c("text-tertiary"))
        .child(t.tr("No models match", "没有匹配的模型"))
}

enum FlyoutItems<'a> {
    Draft {
        agent_id: &'a str,
        choices: &'a [Choice],
        selected: Option<&'a str>,
        indices: Vec<usize>,
    },
    Session {
        agent_id: &'a str,
        group: &'a Group,
        token: u32,
        indices: Vec<usize>,
    },
}

impl<'a> FlyoutItems<'a> {
    fn is_empty(&self) -> bool {
        match self {
            Self::Draft { indices, .. } | Self::Session { indices, .. } => indices.is_empty(),
        }
    }
}

impl Workbench {
    fn model_picker_snapshot<'a>(&'a self, live: &'a Live) -> SessionSnapshot<'a> {
        let session = &self.sessions[self.active];
        let mut snap = SessionSnapshot::from_live(session, live, self.live_reason(self.active));
        if let Some(preview) = &session.live.preview {
            snap.agent_id = &preview.id;
            snap.checked = preview.checked.as_deref();
            snap.slot_error = preview.error.as_deref();
            snap.checking = snap.checked.is_none() && snap.slot_error.is_none();
            snap.options = OptionsView::from_state(session.picker_option_state());
        }
        snap
    }

    pub(in crate::composer) fn focus_agent_rail(
        &mut self,
        step_down: Option<bool>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = &self.live else { return };
        let rail = build_rail(&self.model_picker_snapshot(live), self.theme);
        let enabled: Vec<_> = rail
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.disabled)
            .collect();
        if enabled.is_empty() {
            return;
        }
        let current = enabled
            .iter()
            .position(|(_, item)| item.selected)
            .unwrap_or(0);
        let next = match step_down {
            Some(true) => (current + 1) % enabled.len(),
            Some(false) => (current + enabled.len() - 1) % enabled.len(),
            None => current,
        };
        let (index, entry) = enabled[next];
        if step_down.is_some() && !entry.selected && self.sessions[self.active].is_draft() {
            self.preview_agent(entry.id.clone(), cx);
        }
        let picker = &mut self.composer.model_picker;
        picker.hovered_agent = None;
        picker.rail_focus.focus(window, cx);
        // The selected and hovered fills occupy the first two scroll children.
        picker.rail_scroll.scroll_to_item(index + 2);
        cx.notify();
    }

    pub(super) fn render_live_model_popover(
        &self,
        live: &Live,
        composer_width: f32,
        viewport: Size<Pixels>,
        canvas: RectF,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let id = self.active;
        let session = &self.sessions[id];
        let is_draft = session.is_draft();
        let (vp_w, vp_h) = (viewport.width.as_f32(), viewport.height.as_f32());
        let trigger = current_trigger_bounds(id, is_draft, viewport, canvas);
        let placement = PickerLayout::place(PickerContext {
            viewport_w: vp_w,
            viewport_h: vp_h,
            canvas,
            composer_width,
            is_draft,
            trigger,
        });
        let layout = placement.layout;
        let snap = self.model_picker_snapshot(live);

        // Load options lazily when a checked draft or active session has not fetched them yet.
        let needs_options = matches!(snap.options, OptionsView::Missing)
            && ((!snap.is_draft && snap.live_reason.is_none())
                || (snap.is_draft && snap.checked.is_some()));
        if needs_options {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.active == id
                        && this.composer.open_menu == Some(ComposerMenu::Model)
                        && this.sessions[id].picker_option_state().is_none()
                    {
                        this.load_options(cx);
                    }
                });
            });
        }

        let rail_items = build_rail(&snap, t);
        let token = session.picker_option_state().map_or(0, |s| s.token);
        let rail_loading = snap.is_draft && snap.live_agents.is_none() && rail_items.is_empty();

        let body = classify_body(&snap, t);
        let settings_rows = self.count_settings_rows(&snap, &body, layout);
        let main_cap = layout.main_model_cap(settings_rows);
        self.composer.model_picker.main_cap.set(main_cap);
        let (right, flyout_items) = self.render_picker_right_column(
            id,
            &snap,
            &body,
            main_cap,
            token,
            layout,
            placement.flyout.side,
            cx,
        );
        let rail = self.render_picker_rail(id, &rail_items, rail_loading, layout, cx);

        let surface = row()
            .id("live-models")
            .w(px(layout.width))
            .h(px(layout.height))
            .items_stretch()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(t.c("composer-line-strong"))
            .bg(t.c("bg-surface"))
            .text_color(t.c("text-primary"))
            .shadow(popover_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(rail)
            .child(right);

        let flyout =
            flyout_items.filter(|items| self.composer.model_picker.more_open && !items.is_empty());
        let mut left = placement.left;
        let mut container = row()
            .relative()
            .items_end()
            .gap(px(6.))
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                if this.composer.open_menu == Some(ComposerMenu::Model) {
                    this.composer.dismissed_at = Some((ComposerMenu::Model, ev.position));
                    this.composer.open_menu = None;
                    cx.notify();
                }
            }))
            .child(motion::enter(
                surface,
                "model-menu-in",
                (
                    0.,
                    if placement.side == PickerSide::Above {
                        4.
                    } else {
                        -4.
                    },
                ),
                320,
                t,
            ));
        if let Some(items) = flyout {
            if placement.flyout.side == FlyoutSide::Left {
                left -= placement.flyout.width + 6.;
                container = container.flex_row_reverse();
            }
            let flyout = self.render_more_flyout(id, items, placement.flyout, cx);
            container = container.child(motion::enter(
                flyout,
                "more-models-in",
                (
                    match placement.flyout.side {
                        FlyoutSide::Left => 4.,
                        FlyoutSide::Right => -4.,
                        FlyoutSide::Inside => 0.,
                    },
                    0.,
                ),
                200,
                t,
            ));
        }

        deferred(
            anchored()
                .position(point(px(left), px(placement.top)))
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(container),
        )
        .with_priority(100)
        .into_any_element()
    }

    fn count_settings_rows(
        &self,
        snap: &SessionSnapshot<'_>,
        body: &BodyView<'_>,
        layout: PickerLayout,
    ) -> usize {
        if matches!(body, BodyView::DraftModels { .. })
            && !matches!(snap.options, OptionsView::Ready(_))
        {
            return 1;
        }
        let toggles = snap
            .options
            .controls()
            .filter(|g| g.toggle.is_some())
            .count();
        snap.options.controls().count() - toggles
            + toggles.div_ceil(if layout.width >= 360. { 2 } else { 1 })
    }

    fn render_picker_rail(
        &self,
        id: usize,
        items: &[RailItem],
        loading_skeleton: bool,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let selected = GlideFill::default();
        let hover = GlideFill::default();
        let rail_stop = items
            .iter()
            .position(|entry| entry.selected)
            .or_else(|| items.iter().position(|entry| !entry.disabled));
        let mut list = col()
            .id("live-agent-rail")
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(6.))
            .gap(px(3.))
            .overflow_y_scroll()
            .track_scroll(&self.composer.model_picker.rail_scroll)
            .child(selected.layer(Fill::SelectedAgent, t))
            .child(hover.layer(Fill::Rail, t));

        if loading_skeleton {
            list = list.children((0..3).map(|_| {
                row()
                    .w_full()
                    .h(px(layout.slot_size))
                    .flex_shrink_0()
                    .justify_center()
                    .child(
                        div()
                            .size(px(layout.slot_size))
                            .rounded(px(8.))
                            .bg(t.c("bg-hover")),
                    )
            }));
        } else {
            for (n, entry) in items.iter().enumerate() {
                let agent_id = entry.id.clone();
                let tooltip_text = SharedString::new(entry.tooltip.clone());
                let aria_desc = tooltip_text.clone();
                let ring_bg = if entry.selected {
                    t.c("bg-selected")
                } else {
                    t.c("bg-surface")
                };
                let btn = row()
                    .id(("live-agent", n))
                    .relative()
                    .size(px(layout.slot_size))
                    .justify_center()
                    .rounded(px(8.))
                    .aria_label(SharedString::new(entry.name.clone()))
                    .aria_selected(entry.selected)
                    .when(entry.selected, |d| d.child(selected.target()))
                    .when(entry.disabled, |d| {
                        d.role(gpui::Role::Group)
                            .aria_description(aria_desc)
                            .cursor(CursorStyle::OperationNotAllowed)
                    })
                    .when(!entry.disabled, |d| {
                        d.role(gpui::Role::Tab)
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(rail_stop == Some(n))
                            .when(rail_stop == Some(n), |d| {
                                d.track_focus(&self.composer.model_picker.rail_focus)
                            })
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .when(
                                !entry.selected
                                    && self.composer.model_picker.hovered_agent == Some(n),
                                |d| d.child(hover.target()),
                            )
                            .on_hover(cx.listener(move |this, &over, _, cx| {
                                hover_index(
                                    &mut this.composer.model_picker.hovered_agent,
                                    n,
                                    over,
                                    cx,
                                );
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.active == id && this.sessions[id].is_draft() {
                                    this.preview_agent(agent_id.clone(), cx);
                                }
                            }))
                    })
                    .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
                    .child(
                        div()
                            .when(entry.disabled, |d| d.opacity(0.32))
                            .when(!entry.disabled && entry.dimmed, |d| d.opacity(0.48))
                            .child(icon(
                                entry.icon,
                                layout.mark_size,
                                agent_mark_color(entry.icon, t),
                            )),
                    )
                    .when_some(entry.dot, |d, tone| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(5.))
                                .right(px(5.))
                                .size(px(6.))
                                .rounded_full()
                                .border_1()
                                .border_color(ring_bg)
                                .bg(dot_color(tone, t)),
                        )
                    });

                list = list.child(
                    row()
                        .relative()
                        .w_full()
                        .h(px(layout.slot_size))
                        .flex_shrink_0()
                        .justify_center()
                        .when(entry.selected, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .w(px(3.))
                                    .h(px(14.))
                                    .rounded_full()
                                    .bg(t.c("control-on")),
                            )
                        })
                        .child(btn),
                );
            }
        }

        let manage_label = t.tr("Manage agents…", "管理智能体…");
        let manage_btn = row()
            .w_full()
            .pt(px(2.))
            .pb(px(6.))
            .flex_shrink_0()
            .justify_center()
            .child(
                row()
                    .id("live-agent-manage")
                    .size(px(layout.slot_size))
                    .justify_center()
                    .rounded(px(8.))
                    .role(gpui::Role::Button)
                    .aria_label(manage_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(manage_label).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.composer.open_menu = None;
                        this.settings.open_section(SectionId::Agents);
                        this.navigate(Page::Settings, window, cx);
                    }))
                    .child(icon("Settings02Icon", 16., t.c("icon-default"))),
            );

        let roles = t.tr("Agent roles", "智能体角色");
        col()
            .w(px(layout.rail_width))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .justify_between()
            .border_r_1()
            .border_color(t.c("border-subtle"))
            .when(!layout.compact && self.sessions[id].is_draft(), |rail| {
                rail.child(
                    col()
                        .items_center()
                        .pt(px(6.))
                        .gap(px(5.))
                        .child(
                            row()
                                .id("live-roles")
                                .size(px(layout.slot_size))
                                .justify_center()
                                .rounded(px(8.))
                                .role(gpui::Role::Button)
                                .aria_label(roles)
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .tooltip(move |window, cx| Tooltip::new(roles).build(window, cx))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.composer.open_menu = None;
                                    this.settings.open_section(SectionId::Roles);
                                    this.navigate(Page::Settings, window, cx);
                                }))
                                .child(icon("UserStar01Icon", 16., t.c("icon-default"))),
                        )
                        .child(div().w(px(24.)).h(px(1.)).bg(t.c("border-subtle"))),
                )
            })
            .child(list)
            .child(manage_btn)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_picker_right_column<'a>(
        &'a self,
        id: usize,
        snap: &SessionSnapshot<'a>,
        body: &BodyView<'a>,
        main_cap: usize,
        token: u32,
        layout: PickerLayout,
        flyout_side: FlyoutSide,
        cx: &mut Context<Self>,
    ) -> (Div, Option<FlyoutItems<'a>>) {
        let t = self.theme;
        let session = &self.sessions[id];
        let plan_cards = self
            .live_usage
            .snapshot
            .as_ref()
            .map(|s| s.limits.as_slice());
        let (plan_tier, quota_tag) = plan_header_meta(
            snap.agent_id,
            plan_cards,
            session.host_info.plan.as_ref(),
            t,
        );
        let header = build_header(snap, plan_tier, quota_tag, t);

        let (any_rated, lit_name) = self.inspect_body_models(snap, body);
        let show_strength_cols =
            layout.show_bars() && any_rated && self.composer.model_picker.hovered_model.is_some();

        let head =
            self.render_picker_head(id, snap.agent_id, &header, show_strength_cols, layout, cx);

        let mut flyout: Option<FlyoutItems<'a>> = None;
        let body_el = match body {
            BodyView::Skeleton => skeleton_rows(t, layout.compact),
            BodyView::State(card) => self.render_state_card(id, snap.agent_id, card, layout, cx),
            BodyView::DraftModels {
                agent_id,
                choices,
                selected,
            } => {
                let (el, more) = self.render_draft_models(
                    id,
                    agent_id,
                    choices,
                    *selected,
                    main_cap,
                    layout,
                    flyout_side,
                    cx,
                );
                if !more.is_empty() {
                    flyout = Some(FlyoutItems::Draft {
                        agent_id,
                        choices,
                        selected: *selected,
                        indices: more,
                    });
                }
                el
            }
            BodyView::SessionReady { has_models, .. } => {
                if *has_models && let Some(group) = snap.options.group(Kind::Model) {
                    let (el, more) = self.render_session_models(
                        id,
                        snap.agent_id,
                        group,
                        snap.running,
                        token,
                        main_cap,
                        layout,
                        flyout_side,
                        cx,
                    );
                    if !more.is_empty() {
                        flyout = Some(FlyoutItems::Session {
                            agent_id: snap.agent_id,
                            group,
                            token,
                            indices: more,
                        });
                    }
                    el
                } else {
                    self.render_fixed_model_notice(snap, layout)
                }
            }
        };

        let settings = self.render_settings_section(id, snap, body, token, layout, cx);
        let footer = self.render_picker_footer(snap, body, lit_name, layout, cx);

        let right = col()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .pt(px(4.))
                    .child(head)
                    .child(
                        col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_hidden()
                            .child(body_el),
                    )
                    .when_some(settings, |d, section| d.child(section)),
            )
            .child(footer);

        (right, flyout)
    }

    fn inspect_body_models(
        &self,
        snap: &SessionSnapshot<'_>,
        body: &BodyView<'_>,
    ) -> (bool, Option<String>) {
        let picker = &self.composer.model_picker;
        let active_idx = picker.hovered_model.or(picker.highlighted);
        match body {
            BodyView::DraftModels {
                choices, selected, ..
            } => {
                let any_rated = choices
                    .iter()
                    .any(|c| model_rating(&c.id, &c.name).is_some());
                let lit = active_idx
                    .and_then(|idx| choices.get(idx))
                    .or_else(|| selected.and_then(|sel| choices.iter().find(|c| c.id == sel)))
                    .or_else(|| choices.first())
                    .map(|c| draft_model_label(c).1.unwrap_or_else(|| c.name.clone()));
                (any_rated, lit)
            }
            BodyView::SessionReady {
                has_models: true, ..
            } => {
                if let Some(group) = snap.options.group(Kind::Model) {
                    let any_rated = group
                        .choices
                        .iter()
                        .any(|c| model_rating("", &c.name).is_some());
                    let lit = active_idx
                        .and_then(|idx| group.choices.get(idx))
                        .or_else(|| group.choices.iter().find(|c| c.selected))
                        .or_else(|| group.choices.first())
                        .map(|c| split_qualifier(&c.name).1.unwrap_or(&c.name).to_owned());
                    (any_rated, lit)
                } else {
                    (false, snap.host_model.map(str::to_owned))
                }
            }
            _ => (false, snap.active_agent_name().map(str::to_owned)),
        }
    }

    fn render_picker_head(
        &self,
        id: usize,
        agent_id: &str,
        header: &HeaderView,
        show_strength_cols: bool,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sub_color = match header.tag_tone {
            HeaderTagTone::Muted => t.c("text-tertiary"),
            HeaderTagTone::Accent => t.c("control-on"),
            HeaderTagTone::Attention => t.c("attention"),
            HeaderTagTone::Danger => t.c("danger"),
        };
        let lock_tip = t.tr(
            "Agent is fixed for this conversation",
            "当前会话无法更换智能体",
        );
        let left = row()
            .min_w_0()
            .flex_1()
            .gap(px(6.))
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(header.title.clone()),
            )
            .when(header.locked_session && show_strength_cols, |d| {
                d.child(
                    row()
                        .id("live-session-lock")
                        .flex_shrink_0()
                        .p(px(2.))
                        .rounded(px(4.))
                        .tooltip(move |window, cx| Tooltip::new(lock_tip).build(window, cx))
                        .child(icon("SquareLock02Icon", 11.5, t.c("text-tertiary"))),
                )
            })
            .when_some(
                header.subtitle.as_ref().filter(|_| !show_strength_cols),
                |d, sub| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(sub_color)
                            .child(format!("· {sub}")),
                    )
                },
            )
            .when_some(
                header.quota_tag.as_ref().filter(|_| !show_strength_cols),
                |d, (tag, tone)| {
                    let color = match tone {
                        HeaderTagTone::Muted => t.c("text-tertiary"),
                        HeaderTagTone::Accent => t.c("control-on"),
                        HeaderTagTone::Attention => t.c("attention"),
                        HeaderTagTone::Danger => t.c("danger"),
                    };
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .font_weight(crate::ui::text_medium(tag))
                            .text_color(color)
                            .child(tag.clone()),
                    )
                },
            );

        let mut head = row()
            .h(px(30.))
            .flex_shrink_0()
            .pl(px(12.))
            .pr(px(12.))
            .pb(px(2.))
            .justify_between()
            .gap(px(8.))
            .items_center()
            .child(left);

        if show_strength_cols {
            let cols = [
                t.tr("Speed", "速度"),
                t.tr("Quality", "质量"),
                t.tr("Cost", "费用"),
            ];
            head = head.child(
                row()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .children(cols.into_iter().map(|label| {
                        row()
                            .w(px(40.))
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(label)
                    })),
            );
        } else if header.locked_session {
            head = head.child(
                row()
                    .id("live-session-lock")
                    .flex_shrink_0()
                    .gap(px(4.))
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(t.c("bg-subtle"))
                    .tooltip(move |window, cx| Tooltip::new(lock_tip).build(window, cx))
                    .child(icon("SquareLock02Icon", 11.5, t.c("text-tertiary")))
                    .when(!layout.compact, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Current session", "当前会话")),
                        )
                    }),
            );
        } else if header.can_retry_agent && !agent_id.is_empty() {
            let key = agent_id.to_owned();
            let retry_tip = t.tr("Retry agent check", "重新检查智能体");
            head = head.child(
                row()
                    .id("live-head-retry")
                    .size(px(22.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(5.))
                    .role(gpui::Role::Button)
                    .aria_label(retry_tip)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(retry_tip).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.active == id && this.sessions[id].is_draft() {
                            this.preview_agent(key.clone(), cx);
                        }
                    }))
                    .child(icon("RefreshIcon", 13., t.c("text-secondary"))),
            );
        }

        head
    }

    #[allow(clippy::too_many_arguments)]
    fn render_draft_models(
        &self,
        id: usize,
        agent_id: &str,
        choices: &[Choice],
        selected: Option<&str>,
        main_cap: usize,
        layout: PickerLayout,
        flyout_side: FlyoutSide,
        cx: &mut Context<Self>,
    ) -> (Div, Vec<usize>) {
        let t = self.theme;
        if choices.is_empty() && !self.custom_models_enabled() {
            let agent = agent_id.to_owned();
            let preview = self.sessions[id].live.preview.is_some();
            return (
                col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(16.))
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("text-secondary"))
                            .text_center()
                            .child(t.tr("Using the host default model", "使用主机默认模型")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .text_center()
                            .whitespace_normal()
                            .child(t.tr(
                                "This agent is ready to start with its default model.",
                                "该智能体已就绪，将使用默认模型开始会话。",
                            )),
                    )
                    .when(preview, |d| {
                        d.child(
                            row()
                                .id("accept-default-model")
                                .mt(px(6.))
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(px(6.))
                                .bg(t.c("bg-selected"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .cursor_pointer()
                                .role(gpui::Role::Button)
                                .child(t.tr("Use default model", "使用默认模型"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.active == id {
                                        this.accept_preview(&agent, None, cx);
                                        this.composer.open_menu = None;
                                        this.composer.focus(window, cx);
                                    }
                                })),
                        )
                    }),
                Vec::new(),
            );
        }

        let picker = &self.composer.model_picker;
        let filtering = !picker.more_open && picker.has_filter();
        let selected_idx = selected.and_then(|sel| choices.iter().position(|c| c.id == sel));
        let (shown_indices, more_indices) = if filtering {
            let matched = choices
                .iter()
                .enumerate()
                .filter(|(index, choice)| self.model_visible(*index, &choice.name))
                .map(|(index, _)| index)
                .collect();
            (matched, Vec::new())
        } else {
            partition_models(choices.len(), selected_idx, main_cap)
        };

        let fill = GlideFill::default();
        let pointing = picker.hovered_model.or(picker.highlighted);
        let lit_index = pointing.or(selected_idx);
        let show_bars = layout.show_bars();
        let show_mark = !layout.compact;

        let mut list = col()
            .id("live-model-list")
            .track_focus(&picker.list_focus)
            .flex_initial()
            .min_h_0()
            .w_full()
            .px(px(4.))
            .gap(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.composer.model_picker.scroll);

        if shown_indices.is_empty() {
            list = list.child(empty_match_row(t));
        } else {
            for index in shown_indices {
                let choice = &choices[index];
                let active = self.sessions[id].live.preview.is_none()
                    && selected == Some(choice.id.as_str());
                let highlighted = picker.hovered_model.is_none() && self.model_highlighted(index);
                let hovered = picker.hovered_model == Some(index);
                let lit = lit_index == Some(index);
                let origin = choice.origin.as_ref();
                let (short_title, qualifier) = if origin.is_some() {
                    let (title, detail) = split_qualifier(model_display_name(choice));
                    (title, detail.map(str::to_owned))
                } else {
                    draft_model_label(choice)
                };
                let title = model_line::label(&self.settings.model_line, short_title, origin);
                let whole = model_line::whole(short_title, None, origin);
                let rating = model_rating(&choice.id, &choice.name);
                let mark_name = model_mark(&choice.id, &choice.name, agent_id);
                let key = choice.id.clone();
                let agent = agent_id.to_owned();
                let style = RowStyle {
                    key: "live-choice",
                    index,
                    min_height: layout.row_height,
                    mark_name,
                    show_mark,
                    dimmed: pointing.is_some() && !lit,
                    title: &title,
                    whole: &whole,
                    subtitle: qualifier.as_deref(),
                    rating,
                    show_bars,
                    selected: active,
                    highlighted,
                    hovered,
                    lit,
                    pending: false,
                    disabled: false,
                };
                list = list.child(model_row(
                    t,
                    style,
                    &fill,
                    cx,
                    cx.listener(move |this, _, window, cx| {
                        if this.active != id
                            || !this.sessions[id].is_draft()
                            || this.composer.open_menu != Some(ComposerMenu::Model)
                        {
                            return;
                        }
                        if active {
                            this.composer.open_menu = None;
                            this.composer.focus(window, cx);
                            cx.notify();
                        } else {
                            this.pick_draft_option(
                                ComposerMenu::Model,
                                &agent,
                                key.clone(),
                                window,
                                cx,
                            );
                        }
                    }),
                ));
            }
        }

        let more_count = more_indices.len();
        let mount_hidden_input = !picker.more_open
            && !filtering
            && (self.custom_models_enabled() || show_model_filter(choices.len()));

        let body = col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(fill.layer(Fill::Model, t))
            .when(filtering, |d| d.child(self.model_filter_bar()))
            .when(mount_hidden_input, |d| {
                d.child(self.hidden_model_filter_input())
            })
            .child(list)
            .when(filtering, |d| d.children(self.custom_model_button(id, cx)))
            .when(more_count > 0, |d| {
                d.child(self.render_more_models_row(more_count, flyout_side, cx))
            })
            .child(div().flex_1().min_h_0());

        (body, more_indices)
    }

    fn custom_model_button(&self, id: usize, cx: &mut Context<Self>) -> Option<Div> {
        let query = self.custom_draft_query(cx)?;
        let agent = self.sessions[id].live.picker_agent()?;
        let mark = crate::host::live::mark(&agent.id);
        let t = self.theme;
        let saving = self.composer.model_picker.saving_model.is_some();
        let label = if saving {
            t.tr("Saving…", "保存中…").to_owned()
        } else if t.zh {
            format!("使用自定义模型“{query}”")
        } else {
            format!("Use custom model “{query}”")
        };
        Some(
            div()
                .w_full()
                .flex_shrink_0()
                .p(px(6.))
                .border_t_1()
                .border_color(t.c("border-soft"))
                .child(
                    row()
                        .id("choose-custom-model")
                        .w_full()
                        .min_h(px(30.))
                        .gap(px(8.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .role(gpui::Role::Button)
                        .aria_label(SharedString::new(label.clone()))
                        .child(icon(mark, 14., agent_mark_color(mark, t)))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .font(self.settings.code_font())
                                .text_size(px(self.settings.code_px()))
                                .child(label),
                        )
                        .when(!saving, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(t.c("bg-selected")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.active == id
                                        && this.custom_draft_query(cx).as_deref()
                                            == Some(query.as_str())
                                    {
                                        this.use_custom_draft_model(cx);
                                    }
                                }))
                        }),
                ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_session_models(
        &self,
        id: usize,
        agent_id: &str,
        group: &Group,
        running: bool,
        token: u32,
        main_cap: usize,
        layout: PickerLayout,
        flyout_side: FlyoutSide,
        cx: &mut Context<Self>,
    ) -> (Div, Vec<usize>) {
        let t = self.theme;
        let queued = group.choices.iter().any(|c| c.pending);
        let hint = if group.disabled {
            Some(t.tr("Available when the agent is idle.", "智能体空闲后可选。"))
        } else if queued {
            Some(t.tr(
                "Select the current value to cancel the queued change.",
                "选择当前值可取消排队中的更改。",
            ))
        } else if running {
            Some(t.tr("Changes apply after this turn.", "本轮结束后切换模型。"))
        } else {
            None
        };

        let picker = &self.composer.model_picker;
        let filtering = !picker.more_open && picker.has_filter();
        let selected_idx = group.choices.iter().position(|c| c.selected);
        let (shown_indices, more_indices) = if filtering {
            let matched = group
                .choices
                .iter()
                .enumerate()
                .filter(|(index, choice)| self.model_visible(*index, &choice.name))
                .map(|(index, _)| index)
                .collect();
            (matched, Vec::new())
        } else {
            partition_models(group.choices.len(), selected_idx, main_cap)
        };

        let fill = GlideFill::default();
        let pointing = picker.hovered_model.or(picker.highlighted);
        let lit_index = pointing.or(selected_idx);
        let show_bars = layout.show_bars();
        let show_mark = !layout.compact;

        let mut list = col()
            .id("live-model-list")
            .track_focus(&picker.list_focus)
            .flex_initial()
            .min_h_0()
            .w_full()
            .px(px(4.))
            .gap(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.composer.model_picker.scroll);

        if shown_indices.is_empty() {
            list = list.child(empty_match_row(t));
        } else {
            for index in shown_indices {
                let choice = &group.choices[index];
                let pick = Pick {
                    token,
                    kind: Kind::Model,
                    index,
                };
                let unchanged = choice.pending || (choice.selected && !queued);
                let highlighted = picker.hovered_model.is_none() && self.model_highlighted(index);
                let hovered = picker.hovered_model == Some(index);
                let lit = lit_index == Some(index);
                let (short_title, qualifier) = split_qualifier(&choice.name);
                let origin = choice.origin.as_ref();
                let title = model_line::label(&self.settings.model_line, short_title, origin);
                let whole = model_line::whole(short_title, None, origin);
                let rating = model_rating("", &choice.name);
                let mark_name = model_mark("", &choice.name, agent_id);
                let style = RowStyle {
                    key: "live-model",
                    index,
                    min_height: layout.row_height,
                    mark_name,
                    show_mark,
                    dimmed: pointing.is_some() && !lit,
                    title: &title,
                    whole: &whole,
                    subtitle: qualifier,
                    rating,
                    show_bars,
                    selected: choice.selected,
                    highlighted,
                    hovered,
                    lit,
                    pending: choice.pending,
                    disabled: group.disabled,
                };
                list = list.child(model_row(
                    t,
                    style,
                    &fill,
                    cx,
                    cx.listener(move |this, _, window, cx| {
                        if this.active != id || this.composer.open_menu != Some(ComposerMenu::Model)
                        {
                            return;
                        }
                        if unchanged {
                            this.composer.open_menu = None;
                            this.composer.focus(window, cx);
                            cx.notify();
                        } else {
                            this.change_option(id, pick, false, cx);
                        }
                    }),
                ));
            }
        }

        let more_count = more_indices.len();
        let mount_hidden_input =
            !picker.more_open && !filtering && show_model_filter(group.choices.len());

        let body = col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(fill.layer(Fill::Model, t))
            .when(filtering, |d| d.child(self.model_filter_bar()))
            .when(mount_hidden_input, |d| {
                d.child(self.hidden_model_filter_input())
            })
            .when_some(hint, |d, text| d.child(hint_banner(t, text)))
            .child(list)
            .when(more_count > 0, |d| {
                d.child(self.render_more_models_row(more_count, flyout_side, cx))
            })
            .child(div().flex_1().min_h_0());

        (body, more_indices)
    }

    fn render_more_models_row(
        &self,
        count: usize,
        flyout_side: FlyoutSide,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open = self.composer.model_picker.more_open;
        let label = t.tr("More models", "更多模型");
        let chevron = if flyout_side == FlyoutSide::Left {
            "ArrowLeft01Icon"
        } else {
            "ArrowRight01Icon"
        };
        crate::ui::test_target(div(), "picker-more")
            .w_full()
            .flex_shrink_0()
            .px(px(4.))
            .pt(px(2.))
            .pb(px(4.))
            .child(
                row()
                    .id("live-more-models")
                    .w_full()
                    .h(px(30.))
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(6.))
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .when(open, |d| d.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-selected")))
                    .on_hover(cx.listener(|this, &over, _, cx| {
                        this.hover_more_models(HoverPart::Trigger, over, cx)
                    }))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_more_models(window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(if open {
                                t.c("text-primary")
                            } else {
                                t.c("text-secondary")
                            })
                            .underline()
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(count.to_string()),
                    )
                    .child(icon(chevron, 13., t.c("text-tertiary"))),
            )
    }

    fn render_more_flyout(
        &self,
        id: usize,
        items: FlyoutItems<'_>,
        flyout: FlyoutLayout,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;

        let fill = GlideFill::default();
        let picker = &self.composer.model_picker;
        let pointing = picker.hovered_more.or(picker.highlighted);
        let mut list = col()
            .id("live-more-list")
            .max_h(px(flyout.max_list_height))
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.composer.model_picker.more_scroll);

        let mut count = 0usize;
        match items {
            FlyoutItems::Draft {
                agent_id,
                choices,
                selected,
                indices,
            } => {
                for index in indices {
                    let choice = &choices[index];
                    if !self.model_visible(index, &choice.name) {
                        continue;
                    }
                    count += 1;
                    let active = self.sessions[id].live.preview.is_none()
                        && selected == Some(choice.id.as_str());
                    let mark_name = model_mark(&choice.id, &choice.name, agent_id);
                    let display = model_line::label(
                        &self.settings.model_line,
                        model_display_name(choice),
                        choice.origin.as_ref(),
                    );
                    let tip = model_tooltip(
                        &model_line::whole(&choice.name, None, choice.origin.as_ref()),
                        None,
                        model_rating(&choice.id, &choice.name),
                        t,
                    );
                    let key = choice.id.clone();
                    let agent = agent_id.to_owned();
                    list = list.child(
                        row()
                            .id(("live-more-choice", index))
                            .when(pointing == Some(index), |d| d.child(fill.target()))
                            .w_full()
                            .min_h(px(32.))
                            .flex_shrink_0()
                            .px(px(8.))
                            .gap(px(10.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .role(gpui::Role::Button)
                            .aria_label(SharedString::new(choice.name.clone()))
                            .aria_selected(active)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_hover(cx.listener(move |this, &over, _, cx| {
                                hover_index(
                                    &mut this.composer.model_picker.hovered_more,
                                    index,
                                    over,
                                    cx,
                                );
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active != id
                                    || !this.sessions[id].is_draft()
                                    || this.composer.open_menu != Some(ComposerMenu::Model)
                                {
                                    return;
                                }
                                if active {
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                } else {
                                    this.pick_draft_option(
                                        ComposerMenu::Model,
                                        &agent,
                                        key.clone(),
                                        window,
                                        cx,
                                    );
                                }
                            }))
                            .child(
                                row()
                                    .size(px(20.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .child(icon(mark_name, 16., agent_mark_color(mark_name, t))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui))
                                    .font_weight(crate::ui::text_medium(&display))
                                    .text_color(t.c("text-primary"))
                                    .child(display),
                            )
                            .when(active, |d| {
                                d.child(icon("Tick02Icon", 14., t.c("control-on")))
                            }),
                    );
                }
            }
            FlyoutItems::Session {
                agent_id,
                group,
                token,
                indices,
            } => {
                let queued = group.choices.iter().any(|c| c.pending);
                for index in indices {
                    let choice = &group.choices[index];
                    if !self.model_visible(index, &choice.name) {
                        continue;
                    }
                    count += 1;
                    let pick = Pick {
                        token,
                        kind: Kind::Model,
                        index,
                    };
                    let unchanged = choice.pending || (choice.selected && !queued);
                    let mark_name = model_mark("", &choice.name, agent_id);
                    let display = model_line::label(
                        &self.settings.model_line,
                        &choice.name,
                        choice.origin.as_ref(),
                    );
                    let tip = model_tooltip(
                        &model_line::whole(&choice.name, None, choice.origin.as_ref()),
                        None,
                        model_rating("", &choice.name),
                        t,
                    );
                    list = list.child(
                        row()
                            .id(("live-more-model", index))
                            .when(pointing == Some(index), |d| d.child(fill.target()))
                            .w_full()
                            .min_h(px(32.))
                            .flex_shrink_0()
                            .px(px(8.))
                            .gap(px(10.))
                            .rounded(px(6.))
                            .aria_label(SharedString::new(choice.name.clone()))
                            .aria_selected(choice.selected)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .when(group.disabled, |d| d.opacity(0.55))
                            .when(!group.disabled, |d| {
                                d.cursor_pointer()
                                    .role(gpui::Role::Button)
                                    .on_hover(cx.listener(move |this, &over, _, cx| {
                                        hover_index(
                                            &mut this.composer.model_picker.hovered_more,
                                            index,
                                            over,
                                            cx,
                                        );
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if this.active != id
                                            || this.composer.open_menu != Some(ComposerMenu::Model)
                                        {
                                            return;
                                        }
                                        if unchanged {
                                            this.composer.open_menu = None;
                                            this.composer.focus(window, cx);
                                            cx.notify();
                                        } else {
                                            this.change_option(id, pick, false, cx);
                                        }
                                    }))
                            })
                            .child(
                                row()
                                    .size(px(20.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .child(icon(mark_name, 16., agent_mark_color(mark_name, t))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui))
                                    .font_weight(crate::ui::text_medium(&choice.name))
                                    .text_color(t.c("text-primary"))
                                    .child(display),
                            )
                            .when(choice.selected, |d| {
                                d.child(icon("Tick02Icon", 14., t.c("control-on")))
                            }),
                    );
                }
            }
        }

        if count == 0 {
            list = list.child(empty_match_row(t));
        }

        crate::ui::test_target(col(), "picker-flyout")
            .id("live-more-flyout")
            .when(flyout.side == FlyoutSide::Inside, |d| {
                d.absolute().bottom(px(0.)).right(px(6.))
            })
            .w(px(flyout.width))
            .p(px(4.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.c("composer-line-strong"))
            .bg(t.c("bg-surface"))
            .text_color(t.c("text-primary"))
            .shadow(popover_shadow(t))
            .occlude()
            .on_hover(
                cx.listener(|this, &over, _, cx| {
                    this.hover_more_models(HoverPart::Popup, over, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.pin_more_models();
                    cx.stop_propagation();
                }),
            )
            .child(self.model_filter_bar())
            .child(
                div()
                    .relative()
                    .overflow_hidden()
                    .child(fill.layer(Fill::Model, t))
                    .child(list)
                    .child(crate::ui::scrollbar(
                        "picker-more-scroll",
                        &self.composer.model_picker.more_scroll,
                        t,
                    )),
            )
            .children(self.custom_model_button(id, cx))
    }

    fn render_fixed_model_notice(&self, snap: &SessionSnapshot<'_>, layout: PickerLayout) -> Div {
        let t = self.theme;
        let model = snap
            .host_model
            .or_else(|| snap.active_agent_name())
            .unwrap_or(t.tr("Host default", "主机默认模型"));
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(if layout.compact { 12. } else { 18. }))
            .items_center()
            .justify_center()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(crate::ui::text_medium(model))
                    .text_color(t.c("text-primary"))
                    .text_center()
                    .child(model.to_owned()),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .text_center()
                    .whitespace_normal()
                    .child(t.tr(
                        "Model cannot be changed for this session.",
                        "当前会话不支持切换模型。",
                    )),
            )
    }

    fn render_state_card(
        &self,
        id: usize,
        agent_id: &str,
        card: &StateCard,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let icon_color = if card.tinted_mark {
            agent_mark_color(card.icon, t)
        } else if card.danger_icon {
            t.c("danger")
        } else if card.icon == "FolderMark" {
            t.c("project-folder-body")
        } else {
            t.c("text-tertiary")
        };

        let mut actions = row().mt(px(8.)).gap(px(8.)).flex_wrap().justify_center();

        if let Some((action, action_label)) = card.primary_action {
            let key = agent_id.to_owned();
            let show_refresh = matches!(
                action,
                StateCardAction::RetryLive
                    | StateCardAction::RetryAgent
                    | StateCardAction::ReloadOptions
            );
            actions = actions.child(
                row()
                    .id("live-state-action")
                    .h(px(28.))
                    .px(px(12.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("primary-from"))
                    .text_color(t.c("primary-foreground"))
                    .text_size(px(12.5))
                    .font_weight(crate::ui::ui_medium(t))
                    .role(gpui::Role::Button)
                    .aria_label(action_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("primary-hover-from")))
                    .when(show_refresh, |d| {
                        d.child(icon("RefreshIcon", 13., t.c("primary-foreground")))
                    })
                    .child(action_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active != id {
                            return;
                        }
                        match action {
                            StateCardAction::RetryLive => this.retry_live(id, window, cx),
                            StateCardAction::RetryAgent | StateCardAction::CheckAgent => {
                                if this.sessions[id].is_draft() && !key.is_empty() {
                                    this.preview_agent(key.clone(), cx);
                                }
                            }
                            StateCardAction::ReloadOptions => this.load_options(cx),
                            StateCardAction::OpenSettings => {
                                this.composer.open_menu = None;
                                this.settings.open_section(SectionId::Agents);
                                this.navigate(Page::Settings, window, cx);
                            }
                        }
                    })),
            );
        }

        if card.show_settings {
            let settings_label = t.tr("Settings", "设置");
            actions = actions.child(
                row()
                    .id("live-state-settings")
                    .h(px(28.))
                    .px(px(10.))
                    .gap(px(5.))
                    .rounded(px(8.))
                    .bg(t.c("bg-selected"))
                    .text_color(t.c("text-primary"))
                    .text_size(px(12.5))
                    .font_weight(crate::ui::ui_medium(t))
                    .role(gpui::Role::Button)
                    .aria_label(settings_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(icon("Settings02Icon", 13., t.c("text-secondary")))
                    .child(settings_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.composer.open_menu = None;
                        this.settings.open_section(SectionId::Agents);
                        this.navigate(Page::Settings, window, cx);
                    })),
            );
        }

        let has_actions = card.primary_action.is_some() || card.show_settings;
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(if layout.compact { 14. } else { 22. }))
            .py(px(14.))
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(div().mb(px(2.)).child(icon(
                card.icon,
                if layout.compact { 24. } else { 28. },
                icon_color,
            )))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(crate::ui::ui_medium(t))
                    .text_color(t.c("text-primary"))
                    .text_center()
                    .whitespace_normal()
                    .child(card.title.clone()),
            )
            .child(
                div()
                    .max_w(px(250.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.c("text-tertiary"))
                    .text_center()
                    .whitespace_normal()
                    .child(card.desc.clone()),
            )
            .when(has_actions, |d| d.child(actions))
    }

    fn render_settings_section(
        &self,
        id: usize,
        snap: &SessionSnapshot<'_>,
        body: &BodyView<'_>,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        match body {
            BodyView::DraftModels { .. } => match snap.options {
                OptionsView::Missing | OptionsView::Loading => Some(
                    row()
                        .flex_shrink_0()
                        .h(px(40.))
                        .px(px(12.))
                        .gap(px(10.))
                        .justify_between()
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .gap(px(10.))
                                .child(row().w(px(20.)).justify_center().child(icon(
                                    "BulbIcon",
                                    16.,
                                    t.c("icon-default"),
                                )))
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr("Thinking Level", "思考强度")),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Loading…", "加载中…")),
                        ),
                ),
                OptionsView::Saving => Some(
                    row()
                        .flex_shrink_0()
                        .h(px(40.))
                        .px(px(12.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Applying selection…", "正在应用所选配置…")),
                ),
                OptionsView::Failed(err) => {
                    let retry = t.tr("Retry", "重试");
                    Some(
                        row()
                            .flex_shrink_0()
                            .h(px(40.))
                            .px(px(12.))
                            .justify_between()
                            .gap(px(8.))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("danger"))
                                    .child(options::error_label(err, t)),
                            )
                            .child(
                                row()
                                    .id("live-options-retry")
                                    .flex_shrink_0()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .gap(px(4.))
                                    .rounded(px(5.))
                                    .bg(t.c("bg-selected"))
                                    .text_size(px(11.))
                                    .font_weight(crate::ui::ui_medium(t))
                                    .text_color(t.c("text-primary"))
                                    .role(gpui::Role::Button)
                                    .aria_label(retry)
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(|s| {
                                        s.shadow(inset_ring(t.c("focus-ring-color")))
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .child(icon("RefreshIcon", 11., t.c("text-secondary")))
                                    .child(retry)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.active == id
                                            && this.composer.open_menu == Some(ComposerMenu::Model)
                                        {
                                            this.load_options(cx);
                                        }
                                    })),
                            ),
                    )
                }
                OptionsView::Ready(_) => self.render_settings_controls(id, snap, token, layout, cx),
            },
            BodyView::SessionReady {
                has_settings: true, ..
            } => self.render_settings_controls(id, snap, token, layout, cx),
            _ => None,
        }
    }

    fn render_settings_controls(
        &self,
        id: usize,
        snap: &SessionSnapshot<'_>,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let toggles: Vec<_> = snap
            .options
            .controls()
            .filter(|g| g.toggle.is_some())
            .collect();
        snap.options.controls().next()?;
        let columns = if layout.width >= 360. { 2 } else { 1 };
        let mut controls = col()
            .flex_shrink_0()
            .px(px(4.))
            .py(px(2.))
            .border_t_1()
            .border_color(t.c("border-subtle"));
        if let Some(group) = snap.options.group(Kind::Effort) {
            controls = controls.child(self.render_effort_row(id, group, token, cx));
        }
        for group in snap
            .options
            .controls()
            .filter(|g| g.toggle.is_none() && g.kind != Kind::Effort)
        {
            controls = controls.child(self.render_select_row(id, group, token, layout, cx));
        }
        for pair in toggles.chunks(columns) {
            let mut line = row().w_full().gap(px(6.));
            for group in pair {
                line = line.child(self.render_switch(id, group, token, cx));
            }
            controls = controls.child(line);
        }
        Some(controls)
    }

    fn render_effort_row(
        &self,
        id: usize,
        group: &Group,
        token: u32,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::settings::{EffortOptions, effort_control, effort_glow};
        let t = self.theme;
        let picker = &self.composer.model_picker;
        let levels: Vec<_> = group
            .choices
            .iter()
            .map(|choice| choice.name.as_str())
            .collect();
        let pending = group.choices.iter().position(|choice| choice.pending);
        let selected = group.choices.iter().position(|choice| choice.selected);
        let current = pending.or(selected);
        let active = current.unwrap_or(0);
        let control = effort_control(
            t,
            self.settings.effort_style,
            EffortOptions {
                id: "live-effort-row",
                label: t.tr("Effort", "思考强度"),
                levels: &levels,
                active,
                disabled: group.disabled,
                pending: pending.is_some(),
                expanded: picker.effort_expanded || picker.effort_pinned,
            },
            cx,
            move |this, index, window, cx| {
                if this.active != id || this.composer.open_menu != Some(ComposerMenu::Model) {
                    return;
                }
                this.composer.model_picker.effort_pinned = false;
                if current == Some(index) {
                    this.composer.open_menu = None;
                    this.composer.focus(window, cx);
                    cx.notify();
                } else {
                    this.change_option(
                        id,
                        Pick {
                            token,
                            kind: Kind::Effort,
                            index,
                        },
                        false,
                        cx,
                    );
                }
            },
            |this, cx| {
                this.composer.model_picker.effort_pinned = true;
                this.composer.model_picker.hint = Some(PickerHint::Effort);
                cx.notify();
            },
        )
        .on_hover(cx.listener(|this, is_hovered, _, cx| {
            this.composer.model_picker.effort_expanded = *is_hovered;
            if *is_hovered {
                this.composer.model_picker.hint = Some(PickerHint::Effort);
                this.composer.model_picker.hovered_model = None;
            } else {
                this.composer.model_picker.effort_pinned = false;
                if this.composer.model_picker.hint == Some(PickerHint::Effort) {
                    this.composer.model_picker.hint = None;
                }
            }
            cx.notify();
        }));
        col()
            .relative()
            .child(effort_glow(
                t,
                self.settings.effort_ambient_glow,
                active,
                levels.len(),
            ))
            .child(control)
    }

    fn render_switch(
        &self,
        id: usize,
        group: &Group,
        token: u32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let (key, label, glyph, hint) = match group.kind {
            Kind::Ultracode => (
                "live-ultracode-toggle",
                "Ultracode",
                "WorkflowSquare01Icon",
                PickerHint::Ultracode,
            ),
            Kind::Thinking => (
                "live-thinking-toggle",
                t.tr("Thinking", "思考"),
                "AiBrain01Icon",
                PickerHint::Thinking,
            ),
            _ => (
                "live-speed-toggle",
                t.tr("Fast mode", "快速模式"),
                "FlashIcon",
                PickerHint::Speed,
            ),
        };
        let is_on = group.toggle == Some(true);
        let pick = Pick {
            token,
            kind: group.kind,
            index: usize::from(!is_on),
        };
        let ultra = group.kind == Kind::Ultracode && is_on;
        crate::ui::test_target(row(), key)
            .id(key)
            .h(px(30.))
            .flex_1()
            .min_w_0()
            .px(px(8.))
            .gap(px(10.))
            .rounded(px(6.))
            .items_center()
            .aria_label(label)
            .aria_selected(is_on)
            .when(group.disabled, |d| d.role(gpui::Role::Group).opacity(0.45))
            .when(!group.disabled, |d| {
                d.role(gpui::Role::Button)
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .hover(|s| s.bg(t.c("bg-selected")))
                    .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                        if *is_hovered {
                            this.composer.model_picker.hint = Some(hint);
                            this.composer.model_picker.hovered_model = None;
                        } else if this.composer.model_picker.hint == Some(hint) {
                            this.composer.model_picker.hint = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.active != id || this.composer.open_menu != Some(ComposerMenu::Model)
                        {
                            return;
                        }
                        this.change_option(id, pick, false, cx);
                    }))
            })
            .child(
                row()
                    .w(px(20.))
                    .h(px(20.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(icon(
                        glyph,
                        16.,
                        if is_on {
                            t.c("control-on")
                        } else {
                            t.c("icon-default")
                        },
                    )),
            )
            .child({
                let text = crate::settings::setting_row_label(
                    t,
                    label,
                    if ultra {
                        t.c("composer-ultra-text")
                    } else {
                        t.c("text-primary")
                    },
                );
                if group.kind == Kind::Speed {
                    crate::ui::test_target(text, "live-speed-label")
                } else {
                    text
                }
            })
            .child(
                row()
                    .w(px(26.))
                    .h(px(16.))
                    .p(px(2.))
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .bg(if is_on {
                        t.c("control-on")
                    } else {
                        t.c("track")
                    })
                    .when(is_on, |d| d.justify_end())
                    .when(!is_on, |d| d.justify_start())
                    .child(div().size(px(12.)).rounded(px(3.5)).bg(t.c("switch-thumb"))),
            )
    }

    fn render_select_row(
        &self,
        id: usize,
        group: &Group,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let queued = group.choices.iter().any(|c| c.pending);
        let context = group.kind == Kind::Context;
        let preset = group.kind == Kind::Preset;
        let (key, row_key, hint) = if preset {
            (
                "live-preset",
                "live-preset-row",
                PickerHint::Preset(group.locked),
            )
        } else if context {
            ("live-context", "live-context-row", PickerHint::Context)
        } else {
            ("live-speed", "live-speed-row", PickerHint::Speed)
        };
        let thumb_border = segment_thumb_border(t);
        let wrap = group.choices.len() > 4 || (layout.compact && group.choices.len() > 3);

        let track = row()
            .flex_1()
            .min_w_0()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(6.))
            .bg(t.c("bg-selected"))
            .when(wrap, |d| d.flex_wrap())
            .when(group.disabled, |d| d.opacity(0.5))
            .children(group.choices.iter().enumerate().map(|(index, choice)| {
                let pick = Pick {
                    token,
                    kind: group.kind,
                    index,
                };
                let unchanged = choice.pending || (choice.selected && !queued);
                let intense = group.kind == Kind::Speed
                    && speed_badge_tone(&choice.name) == Some(SpeedTone::Intense);
                let fg = if choice.pending {
                    t.c("control-on")
                } else if choice.selected && intense {
                    t.c("warning")
                } else if choice.selected {
                    t.c("text-primary")
                } else {
                    t.c("text-secondary")
                };

                row()
                    .id((key, index))
                    .flex_1()
                    .min_w(px(if wrap { 54. } else { 0. }))
                    .h(px(20.))
                    .px(px(6.))
                    .justify_center()
                    .rounded(px(4.5))
                    .aria_label(SharedString::new(choice.name.clone()))
                    .aria_selected(choice.selected)
                    .when(choice.selected, |d| {
                        d.bg(t.c("composer-thumb"))
                            .border_1()
                            .border_color(thumb_border)
                    })
                    .when(!choice.selected && choice.pending, |d| {
                        d.bg(t.c("control-on-tint"))
                            .border_1()
                            .border_color(t.c("control-on").opacity(0.55))
                    })
                    .when(group.disabled, |d| {
                        d.role(gpui::Role::Group).cursor_default()
                    })
                    .when(!group.disabled, |d| {
                        d.role(gpui::Role::Button)
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .when(!choice.selected && !choice.pending, |s| {
                                s.hover(|h| h.text_color(t.c("text-primary")))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active != id
                                    || this.composer.open_menu != Some(ComposerMenu::Model)
                                {
                                    return;
                                }
                                if unchanged {
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                } else {
                                    this.change_option(id, pick, false, cx);
                                }
                            }))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(crate::ui::text_medium(&choice.name))
                            .text_color(fg)
                            .child(choice.name.clone()),
                    )
            }));

        row()
            .id(row_key)
            .min_h(px(32.))
            .w_full()
            .flex_shrink_0()
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(6.))
            .items_center()
            .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                if *is_hovered {
                    this.composer.model_picker.hint = Some(hint);
                    this.composer.model_picker.hovered_model = None;
                    cx.notify();
                } else if this.composer.model_picker.hint == Some(hint) {
                    this.composer.model_picker.hint = None;
                    cx.notify();
                }
            }))
            .child(
                row()
                    .w(px(20.))
                    .h(px(20.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(icon(
                        if preset {
                            "UserMultiple02Icon"
                        } else if context {
                            "Layers01Icon"
                        } else {
                            "FlashIcon"
                        },
                        16.,
                        t.c("icon-default"),
                    )),
            )
            .child(track)
    }

    fn render_picker_footer(
        &self,
        snap: &SessionSnapshot<'_>,
        body: &BodyView<'_>,
        lit_name: Option<String>,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let caption: String = match self.composer.model_picker.hint {
            Some(PickerHint::Effort) => t
                .tr(
                    "Higher thinks longer and uses more of your plan · Alt+E",
                    "强度越高，思考越久，消耗的套餐额度也越多 · Alt+E",
                )
                .into(),
            Some(PickerHint::Ultracode) => t
                .tr(
                    "Ultracode workflows for large tasks",
                    "Ultracode · 用于大型任务的工作流",
                )
                .into(),
            Some(PickerHint::Thinking) => t.tr("Thinking", "思考").into(),
            Some(PickerHint::Context) => t.tr("Context window", "上下文窗口").into(),
            Some(PickerHint::Preset(true)) => t
                .tr(
                    "Start a new session to change the agent preset.",
                    "会话开始后预设已锁定，如需切换请新建会话。",
                )
                .into(),
            Some(PickerHint::Preset(false)) => t.tr("Agent preset", "Agent 预设").into(),
            Some(PickerHint::Speed) => t
                .tr(
                    "Faster responses, uses more of your plan",
                    "更快返回结果，消耗更多套餐额度",
                )
                .into(),
            None => match body {
                BodyView::Skeleton => t
                    .tr("Reading available models…", "正在读取可用模型…")
                    .into(),
                _ if snap.running => t
                    .tr("Changes apply after this turn", "本轮结束后应用更改")
                    .into(),
                _ => lit_name
                    .or_else(|| snap.active_agent_name().map(str::to_owned))
                    .unwrap_or_default(),
            },
        };

        let caption = SharedString::from(caption);
        let reset = self.provider_reset_button(self.active, cx);
        row()
            .h(px(34.))
            .flex_shrink_0()
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(8.))
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(motion::enter(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(caption.clone()),
                caption,
                (0., 2.),
                220,
                t,
            ))
            .when(reset.is_none() && !layout.compact, |d| {
                d.child(
                    row()
                        .flex_shrink_0()
                        .gap(px(2.))
                        .child(kbd_cap(t, "↑↓", false))
                        .child(kbd_cap(t, "↵", true)),
                )
            })
            .when_some(reset, |d, button| {
                d.child(crate::ui::test_target(row(), "sc-clear-provider").child(button))
            })
    }
}

#[cfg(test)]
mod motion_tests {
    use super::meter_segment;

    #[test]
    fn meters_light_in_sequence_and_settle_at_their_original_height() {
        assert!(meter_segment(40., 0, 0).0 > 0.);
        assert_eq!(meter_segment(40., 0, 1), (0., 4.));
        assert_eq!(meter_segment(65., 1, 0), (0., 4.));
        assert_eq!(meter_segment(162., 0, 0).1, 6.4);
        assert_eq!(meter_segment(680., 2, 4), (1., 4.));
    }
}
