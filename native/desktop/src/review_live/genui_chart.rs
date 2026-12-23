use gpui::{
    Context, Div, FontWeight, InteractiveElement as _, MouseButton, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, relative,
};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

use super::{
    State,
    genui::{
        GenUiCard, GenUiChart, GenUiChartPoint, GenUiChartType, GenUiDraft, GenUiTabScope,
        GenUiTone, GenUiValue,
    },
    view::RenderOpts,
};

const CHART_PALETTE: [&str; 8] = [
    "focus",
    "success",
    "attention-dot",
    "merged",
    "agent-teal",
    "warning",
    "danger",
    "text-tertiary",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ChartScale {
    pub domain_min: f64,
    pub domain_max: f64,
    pub span: f64,
    pub has_negative: bool,
    pub has_positive: bool,
}

/// Zero-anchored cartesian value domain matching `src/shared/genui-chart.ts`.
pub(crate) fn compute_chart_scale(values: &[f64]) -> ChartScale {
    let mut raw_min = 0.0_f64;
    let mut raw_max = 0.0_f64;
    let mut has_negative = false;
    let mut has_positive = false;

    for &raw in values {
        let v = if raw.is_finite() && raw != 0.0 {
            raw
        } else {
            0.0
        };
        if v < 0.0 {
            has_negative = true;
            if v < raw_min {
                raw_min = v;
            }
        } else if v > 0.0 {
            has_positive = true;
            if v > raw_max {
                raw_max = v;
            }
        }
    }

    if !has_negative && !has_positive {
        return ChartScale {
            domain_min: 0.0,
            domain_max: 1.0,
            span: 1.0,
            has_negative: false,
            has_positive: false,
        };
    }

    let span = raw_max - raw_min;
    ChartScale {
        domain_min: raw_min,
        domain_max: raw_max,
        span: if span > 0.0 { span } else { 1.0 },
        has_negative,
        has_positive,
    }
}

pub(crate) fn format_chart_number(value: f64, unit: Option<&str>) -> String {
    let clean = if !value.is_finite() || value == 0.0 {
        0.0
    } else {
        value
    };
    let num = if (clean - clean.round()).abs() < 1e-9 && clean.abs() < 1e15 {
        format!("{}", clean.round() as i64)
    } else {
        let s = format!("{clean:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    match unit {
        Some(u) if !u.is_empty() => format!("{num}{u}"),
        _ => num,
    }
}

pub(crate) fn effective_chart_value(
    chart: &GenUiChart,
    draft: Option<&GenUiDraft>,
) -> Option<String> {
    let bind_key = chart.bind_selected.as_deref()?;
    if let Some(GenUiValue::String(s)) = draft.and_then(|d| d.values.get(bind_key)) {
        return Some(s.clone());
    }
    Some(chart.value.clone().unwrap_or_default())
}

pub(crate) fn toggle_chart_label(current: Option<&str>, label: &str) -> String {
    if current == Some(label) {
        String::new()
    } else {
        label.to_owned()
    }
}

#[cfg(test)]
pub(crate) fn format_chart_answer(
    chart: &GenUiChart,
    draft: Option<&GenUiDraft>,
    zh: bool,
) -> String {
    let selected = effective_chart_value(chart, draft).unwrap_or_default();
    if selected.is_empty() {
        return if zh { "（无）" } else { "(none)" }.to_owned();
    }
    if let Some(pt) = chart.data.iter().find(|p| p.label == selected) {
        let val = format_chart_number(pt.value.as_f64().unwrap_or(0.0), chart.unit.as_deref());
        return format!("{} ({val})", pt.label);
    }
    selected
}

fn tone_token(tone: Option<GenUiTone>, idx: usize) -> &'static str {
    match tone {
        Some(GenUiTone::Accent) => "focus",
        Some(GenUiTone::Ok) => "success",
        Some(GenUiTone::Warn) => "warning",
        Some(GenUiTone::Danger) => "danger",
        Some(GenUiTone::Fox) => "attention-dot",
        Some(GenUiTone::Neutral) => "text-tertiary",
        Some(GenUiTone::Unknown) | None => CHART_PALETTE[idx % CHART_PALETTE.len()],
    }
}

fn view_anchor_key(opts: &RenderOpts<'_>) -> String {
    opts.anchor
        .map(str::to_owned)
        .unwrap_or_else(|| format!("msg:{}", opts.msg_ix))
}

fn chart_type_label(kind: GenUiChartType, t: Theme) -> &'static str {
    match kind {
        GenUiChartType::Bar => t.tr("Bar chart", "柱状图"),
        GenUiChartType::Line => t.tr("Line chart", "折线图"),
        GenUiChartType::Donut => t.tr("Donut chart", "环形图"),
        GenUiChartType::Unknown => t.tr("Chart", "图表"),
    }
}

fn point_f64(pt: &GenUiChartPoint) -> f64 {
    pt.value.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0)
}

#[allow(clippy::too_many_arguments)]
fn attach_point_click(
    el: gpui::Stateful<Div>,
    can_pick: bool,
    is_bound: bool,
    session_ix: usize,
    anchor_live: Option<String>,
    view_anchor: String,
    digest: String,
    chart_id: String,
    bind_key: Option<String>,
    next_label: String,
    focused: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    el.when(can_pick, |b| {
        b.cursor_pointer()
            .when(focused, |f| {
                f.focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
            })
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if is_bound {
                    if let (Some(a), Some(key)) = (anchor_live.clone(), bind_key.clone()) {
                        this.set_genui_value(
                            session_ix,
                            a,
                            digest.clone(),
                            key,
                            GenUiValue::String(next_label.clone()),
                            cx,
                        );
                    }
                } else {
                    this.toggle_genui_chart_local(
                        session_ix,
                        view_anchor.clone(),
                        chart_id.clone(),
                        next_label.clone(),
                        cx,
                    );
                }
            }))
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_charts(
    genui: &GenUiCard,
    digest: &str,
    state: &State,
    draft: Option<&GenUiDraft>,
    interactive: bool,
    scope: &[GenUiTabScope],
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !genui
        .charts
        .iter()
        .any(|c| c.tab_scope.as_slice() == scope && !c.data.is_empty())
    {
        return None;
    }
    let t = opts.t;
    let narrow = opts.width < 460.0;
    let mut wrapper = col().w_full().min_w_0().gap(px(10.0));
    let view_anchor = view_anchor_key(opts);

    for (c_idx, chart) in genui.charts.iter().enumerate() {
        if chart.data.is_empty() || chart.tab_scope.as_slice() != scope {
            continue;
        }
        let is_bound = chart.bind_selected.is_some();
        let selected_label: Option<String> = if is_bound {
            effective_chart_value(chart, draft).filter(|s| !s.is_empty())
        } else {
            state
                .genui_chart_local_for(opts.session_ix, &view_anchor, &chart.id)
                .map(str::to_owned)
        };
        let active_point = selected_label
            .as_deref()
            .and_then(|lbl| chart.data.iter().find(|p| p.label == lbl));
        let can_pick = !is_bound || interactive;
        let base_key = ((opts.session_ix as u64) << 36)
            | ((opts.msg_ix as u64) << 18)
            | ((c_idx as u64) << 12)
            | 0x800;

        let mut box_el = col()
            .w_full()
            .min_w_0()
            .rounded(px(7.0))
            .bg(t.c("bg-code-block"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .px(px(10.0))
            .py(px(9.0))
            .gap(px(8.0));

        // Header: title + chart type / active selection KPI
        let title_str = chart
            .title
            .clone()
            .unwrap_or_else(|| chart_type_label(chart.chart_type, t).to_owned());
        let active_chip = active_point.map(|pt| {
            format!(
                "{}: {}",
                pt.label,
                format_chart_number(point_f64(pt), chart.unit.as_deref())
            )
        });
        box_el = box_el.child(
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("thread-ink"))
                        .child(title_str),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(6.0))
                        .items_center()
                        .when_some(active_chip, |d, chip| {
                            d.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(999.0))
                                    .bg(t.c("control-on-tint"))
                                    .font_family(opts.code_family)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(chip),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("thread-muted"))
                                .child(chart_type_label(chart.chart_type, t)),
                        ),
                ),
        );

        let body = match chart.chart_type {
            GenUiChartType::Donut => render_donut_body(
                chart,
                selected_label.as_deref(),
                active_point,
                can_pick,
                is_bound,
                base_key,
                &view_anchor,
                digest,
                opts,
                cx,
            ),
            GenUiChartType::Line => render_line_body(
                chart,
                selected_label.as_deref(),
                can_pick,
                is_bound,
                narrow,
                base_key,
                &view_anchor,
                digest,
                opts,
                cx,
            ),
            GenUiChartType::Bar | GenUiChartType::Unknown => render_bar_body(
                chart,
                selected_label.as_deref(),
                can_pick,
                is_bound,
                narrow,
                base_key,
                &view_anchor,
                digest,
                opts,
                cx,
            ),
        };
        box_el = box_el.child(body);

        if let Some(note) = active_point
            .and_then(|p| p.note.as_ref())
            .filter(|n| !n.is_empty())
        {
            box_el = box_el.child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(6.0))
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .items_start()
                    .child(div().pt(px(1.5)).child(icon(
                        "InformationCircleIcon",
                        12.5,
                        t.c("control-on"),
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.0))
                            .text_color(t.c("text-secondary"))
                            .child(note.clone()),
                    ),
            );
        }

        wrapper = wrapper.child(box_el);
    }

    Some(wrapper)
}

#[allow(clippy::too_many_arguments)]
fn render_donut_body(
    chart: &GenUiChart,
    selected_label: Option<&str>,
    active_point: Option<&GenUiChartPoint>,
    can_pick: bool,
    is_bound: bool,
    base_key: u64,
    view_anchor: &str,
    digest: &str,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let total: f64 = chart.data.iter().map(|p| point_f64(p).max(0.0)).sum();
    let unit = chart.unit.as_deref();

    let (hero_val, hero_sub) = if let Some(pt) = active_point {
        let v = point_f64(pt);
        let pct = if total > 0.0 {
            ((v.max(0.0) / total) * 100.0).round() as i64
        } else {
            0
        };
        (
            format_chart_number(v, unit),
            format!("{} · {pct}%", pt.label),
        )
    } else {
        (
            format_chart_number(total, unit),
            t.tr("Total", "总计").to_owned(),
        )
    };

    let mut seg_bar = row()
        .w_full()
        .h(px(12.0))
        .rounded_full()
        .overflow_hidden()
        .gap(px(1.5))
        .bg(t.c("bg-subtle"));

    for (idx, pt) in chart.data.iter().enumerate() {
        let v = point_f64(pt).max(0.0);
        if total <= 0.0 || v <= 0.0 {
            continue;
        }
        let share = (v / total) as f32;
        let is_sel = selected_label == Some(pt.label.as_str());
        let dimmed = selected_label.is_some() && !is_sel;
        let next = toggle_chart_label(selected_label, &pt.label);
        let seg = div()
            .id(("rv-gc-seg", base_key + idx as u64))
            .role(Role::Button)
            .aria_label(format!("{}: {}", pt.label, format_chart_number(v, unit)))
            .h_full()
            .w(relative(share))
            .min_w(px(3.0))
            .bg(t.c(tone_token(pt.tone, idx)))
            .when(dimmed, |d| d.opacity(0.34));
        seg_bar = seg_bar.child(attach_point_click(
            seg,
            can_pick,
            is_bound,
            opts.session_ix,
            opts.anchor.map(str::to_owned),
            view_anchor.to_owned(),
            digest.to_owned(),
            chart.id.clone(),
            chart.bind_selected.clone(),
            next,
            opts.focused,
            t,
            cx,
        ));
    }

    let mut legend = col().w_full().min_w_0().gap(px(4.0));
    for (idx, pt) in chart.data.iter().enumerate() {
        let v = point_f64(pt);
        let pct = if total > 0.0 {
            ((v.max(0.0) / total) * 100.0).round() as i64
        } else {
            0
        };
        let is_sel = selected_label == Some(pt.label.as_str());
        let next = toggle_chart_label(selected_label, &pt.label);
        let val_str = format!("{} ({pct}%)", format_chart_number(v, unit));
        let item = row()
            .id(("rv-gc-leg", base_key + 64 + idx as u64))
            .role(Role::Button)
            .aria_label(format!("{} {val_str}", pt.label))
            .w_full()
            .min_w_0()
            .justify_between()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .bg(if is_sel {
                t.c("control-on-tint")
            } else {
                t.c("bg-surface")
            })
            .border_1()
            .border_color(if is_sel {
                t.c("control-on")
            } else {
                t.c("border-subtle")
            })
            .when(can_pick && !is_sel, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(7.0))
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(t.c(tone_token(pt.tone, idx))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.0))
                            .font_weight(if is_sel {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_sel {
                                t.c("control-on")
                            } else {
                                t.c("text-primary")
                            })
                            .child(pt.label.clone()),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(5.0))
                    .items_center()
                    .child(
                        div()
                            .font_family(opts.code_family)
                            .text_size(px(t.ui - 1.0))
                            .text_color(if is_sel {
                                t.c("control-on")
                            } else {
                                t.c("text-secondary")
                            })
                            .child(val_str),
                    )
                    .when(is_sel, |d| {
                        d.child(icon("Tick02Icon", 11.5, t.c("control-on")))
                    }),
            );
        legend = legend.child(attach_point_click(
            item,
            can_pick,
            is_bound,
            opts.session_ix,
            opts.anchor.map(str::to_owned),
            view_anchor.to_owned(),
            digest.to_owned(),
            chart.id.clone(),
            chart.bind_selected.clone(),
            next,
            opts.focused,
            t,
            cx,
        ));
    }

    col()
        .w_full()
        .min_w_0()
        .gap(px(8.0))
        .child(
            row()
                .w_full()
                .items_baseline()
                .justify_between()
                .gap(px(8.0))
                .px(px(9.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .font_family(opts.code_family)
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("thread-ink"))
                        .child(hero_val),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("thread-muted"))
                        .child(hero_sub),
                ),
        )
        .child(seg_bar)
        .child(legend)
}

#[allow(clippy::too_many_arguments)]
fn render_bar_body(
    chart: &GenUiChart,
    selected_label: Option<&str>,
    can_pick: bool,
    is_bound: bool,
    narrow: bool,
    base_key: u64,
    view_anchor: &str,
    digest: &str,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let unit = chart.unit.as_deref();
    let values: Vec<f64> = chart.data.iter().map(point_f64).collect();
    let scale = compute_chart_scale(&values);

    // Dense or narrow bar datasets render as horizontal value bars so labels never collide.
    let use_horizontal = chart.data.len() > 10 || (narrow && chart.data.len() > 5);
    if use_horizontal {
        return render_horizontal_bars(
            chart,
            &scale,
            selected_label,
            can_pick,
            is_bound,
            base_key,
            view_anchor,
            digest,
            opts,
            cx,
        );
    }

    let plot_h = (chart.height.unwrap_or(170) as f32).clamp(112.0, 210.0) - 34.0;
    let pos_h = if scale.has_negative {
        (plot_h * (scale.domain_max / scale.span) as f32).max(if scale.has_positive {
            24.0
        } else {
            0.0
        })
    } else {
        plot_h
    };
    let neg_h = if scale.has_negative {
        (plot_h - pos_h).max(24.0)
    } else {
        0.0
    };

    let scale_strip = row()
        .w_full()
        .justify_between()
        .items_center()
        .text_size(px(10.5))
        .font_family(opts.code_family)
        .text_color(t.c("thread-muted"))
        .child(format!(
            "{} {}",
            t.tr("Max", "最大"),
            format_chart_number(scale.domain_max, unit)
        ))
        .when(scale.has_negative, |d| d.child("0"))
        .child(format!(
            "{} {}",
            t.tr("Min", "最小"),
            format_chart_number(scale.domain_min, unit)
        ));

    let mut cols_row = row()
        .w_full()
        .min_w_0()
        .gap(px(6.0))
        .items_end()
        .px(px(6.0))
        .pt(px(6.0))
        .pb(px(4.0))
        .rounded(px(6.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"));

    for (idx, pt) in chart.data.iter().enumerate() {
        let v = point_f64(pt);
        let is_sel = selected_label == Some(pt.label.as_str());
        let dimmed = selected_label.is_some() && !is_sel;
        let next = toggle_chart_label(selected_label, &pt.label);
        let color = t.c(tone_token(pt.tone, idx));
        let val_label = format_chart_number(v, unit);

        let pos_bar_h = if v > 0.0 && scale.domain_max > 0.0 {
            ((v / scale.domain_max) as f32 * (pos_h - 16.0).max(8.0)).max(4.0)
        } else {
            0.0
        };
        let neg_bar_h = if v < 0.0 && scale.domain_min < 0.0 {
            (((-v) / (-scale.domain_min)) as f32 * (neg_h - 16.0).max(8.0)).max(4.0)
        } else {
            0.0
        };

        let mut bar_col = col()
            .id(("rv-gc-bar", base_key + idx as u64))
            .role(Role::Button)
            .aria_label(format!("{}: {val_label}", pt.label))
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(3.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .when(is_sel, |d| d.bg(t.c("control-on-tint")))
            .when(can_pick && !is_sel, |d| d.hover(|s| s.bg(t.c("bg-hover"))));

        // Positive region above baseline
        if pos_h > 0.0 {
            let mut pos_zone = col()
                .w_full()
                .h(px(pos_h))
                .justify_end()
                .items_center()
                .gap(px(2.0));
            if v >= 0.0 {
                pos_zone = pos_zone.child(
                    div()
                        .font_family(opts.code_family)
                        .text_size(px(10.0))
                        .text_color(if is_sel {
                            t.c("thread-ink")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(val_label.clone()),
                );
            }
            if pos_bar_h > 0.0 {
                pos_zone = pos_zone.child(
                    div()
                        .w(px(26.0))
                        .max_w_full()
                        .h(px(pos_bar_h))
                        .rounded_t(px(4.0))
                        .bg(color)
                        .when(dimmed, |d| d.opacity(0.36)),
                );
            } else if v == 0.0 {
                pos_zone = pos_zone.child(
                    div()
                        .w(px(26.0))
                        .max_w_full()
                        .h(px(2.0))
                        .rounded_full()
                        .bg(color)
                        .when(dimmed, |d| d.opacity(0.36)),
                );
            }
            bar_col = bar_col.child(pos_zone);
        }

        // Zero baseline
        bar_col = bar_col.child(div().w_full().h(px(1.0)).bg(if scale.has_negative {
            t.c("border-strong")
        } else {
            t.c("border-subtle")
        }));

        // Negative region below baseline
        if neg_h > 0.0 {
            let mut neg_zone = col()
                .w_full()
                .h(px(neg_h))
                .justify_start()
                .items_center()
                .gap(px(2.0));
            if neg_bar_h > 0.0 {
                neg_zone = neg_zone.child(
                    div()
                        .w(px(26.0))
                        .max_w_full()
                        .h(px(neg_bar_h))
                        .rounded_b(px(4.0))
                        .bg(color)
                        .when(dimmed, |d| d.opacity(0.36)),
                );
                neg_zone = neg_zone.child(
                    div()
                        .font_family(opts.code_family)
                        .text_size(px(10.0))
                        .text_color(if is_sel {
                            t.c("thread-ink")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(val_label),
                );
            } else if v == 0.0 && pos_h == 0.0 {
                neg_zone = neg_zone
                    .child(
                        div()
                            .w(px(26.0))
                            .max_w_full()
                            .h(px(2.0))
                            .rounded_full()
                            .bg(color)
                            .when(dimmed, |d| d.opacity(0.36)),
                    )
                    .child(
                        div()
                            .font_family(opts.code_family)
                            .text_size(px(10.0))
                            .text_color(if is_sel {
                                t.c("thread-ink")
                            } else {
                                t.c("text-secondary")
                            })
                            .child(val_label),
                    );
            }
            bar_col = bar_col.child(neg_zone);
        }

        // Category label
        bar_col = bar_col.child(
            div()
                .w_full()
                .min_w_0()
                .truncate()
                .text_center()
                .text_size(px(10.5))
                .font_weight(if is_sel {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_sel {
                    t.c("control-on")
                } else {
                    t.c("text-tertiary")
                })
                .child(pt.label.clone()),
        );

        cols_row = cols_row.child(attach_point_click(
            bar_col,
            can_pick,
            is_bound,
            opts.session_ix,
            opts.anchor.map(str::to_owned),
            view_anchor.to_owned(),
            digest.to_owned(),
            chart.id.clone(),
            chart.bind_selected.clone(),
            next,
            opts.focused,
            t,
            cx,
        ));
    }

    col()
        .w_full()
        .min_w_0()
        .gap(px(5.0))
        .child(scale_strip)
        .child(cols_row)
}

#[allow(clippy::too_many_arguments)]
fn render_horizontal_bars(
    chart: &GenUiChart,
    scale: &ChartScale,
    selected_label: Option<&str>,
    can_pick: bool,
    is_bound: bool,
    base_key: u64,
    view_anchor: &str,
    digest: &str,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let unit = chart.unit.as_deref();
    let abs_max = scale.domain_max.abs().max(scale.domain_min.abs()).max(1e-9);
    let mut list = col().w_full().min_w_0().gap(px(4.0));

    for (idx, pt) in chart.data.iter().enumerate() {
        let v = point_f64(pt);
        let share = (v.abs() / abs_max).clamp(0.0, 1.0) as f32;
        let is_sel = selected_label == Some(pt.label.as_str());
        let dimmed = selected_label.is_some() && !is_sel;
        let next = toggle_chart_label(selected_label, &pt.label);
        let val_str = format_chart_number(v, unit);
        let color = t.c(tone_token(pt.tone, idx));

        let item = col()
            .id(("rv-gc-hbar", base_key + idx as u64))
            .role(Role::Button)
            .aria_label(format!("{}: {val_str}", pt.label))
            .w_full()
            .min_w_0()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .bg(if is_sel {
                t.c("control-on-tint")
            } else {
                t.c("bg-surface")
            })
            .border_1()
            .border_color(if is_sel {
                t.c("control-on")
            } else {
                t.c("border-subtle")
            })
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.0))
                            .font_weight(if is_sel {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_sel {
                                t.c("control-on")
                            } else {
                                t.c("text-primary")
                            })
                            .child(pt.label.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(opts.code_family)
                            .text_size(px(t.ui - 1.0))
                            .text_color(if is_sel {
                                t.c("control-on")
                            } else {
                                t.c("text-secondary")
                            })
                            .child(val_str),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.0))
                    .rounded_full()
                    .bg(t.c("bg-subtle"))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(share.max(if v != 0.0 { 0.03 } else { 0.0 })))
                            .rounded_full()
                            .bg(color)
                            .when(dimmed, |d| d.opacity(0.36)),
                    ),
            );
        list = list.child(attach_point_click(
            item,
            can_pick,
            is_bound,
            opts.session_ix,
            opts.anchor.map(str::to_owned),
            view_anchor.to_owned(),
            digest.to_owned(),
            chart.id.clone(),
            chart.bind_selected.clone(),
            next,
            opts.focused,
            t,
            cx,
        ));
    }

    list
}

#[allow(clippy::too_many_arguments)]
fn render_line_body(
    chart: &GenUiChart,
    selected_label: Option<&str>,
    can_pick: bool,
    is_bound: bool,
    narrow: bool,
    base_key: u64,
    view_anchor: &str,
    digest: &str,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let unit = chart.unit.as_deref();
    let values: Vec<f64> = chart.data.iter().map(point_f64).collect();
    let scale = compute_chart_scale(&values);
    let min_v = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let latest_v = values.last().copied().unwrap_or(0.0);

    let summary_strip = row()
        .w_full()
        .flex_wrap()
        .justify_between()
        .gap(px(8.0))
        .text_size(px(10.5))
        .font_family(opts.code_family)
        .text_color(t.c("thread-muted"))
        .child(format!(
            "{} {}",
            t.tr("Min", "最低"),
            format_chart_number(min_v, unit)
        ))
        .child(format!(
            "{} {}",
            t.tr("Max", "最高"),
            format_chart_number(max_v, unit)
        ))
        .child(format!(
            "{} {}",
            t.tr("Latest", "最新"),
            format_chart_number(latest_v, unit)
        ));

    if chart.data.len() > 10 || (narrow && chart.data.len() > 5) {
        return col()
            .w_full()
            .min_w_0()
            .gap(px(5.0))
            .child(summary_strip)
            .child(render_horizontal_bars(
                chart,
                &scale,
                selected_label,
                can_pick,
                is_bound,
                base_key,
                view_anchor,
                digest,
                opts,
                cx,
            ));
    }

    let plot_h = (chart.height.unwrap_or(170) as f32).clamp(112.0, 200.0) - 34.0;
    let zero_frac = (scale.domain_max / scale.span).clamp(0.0, 1.0) as f32;
    let zero_y = zero_frac * (plot_h - 14.0) + 7.0;

    let mut cols_row = row()
        .w_full()
        .min_w_0()
        .gap(px(4.0))
        .px(px(6.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"));

    for (idx, pt) in chart.data.iter().enumerate() {
        let v = point_f64(pt);
        let is_sel = selected_label == Some(pt.label.as_str());
        let dimmed = selected_label.is_some() && !is_sel;
        let next = toggle_chart_label(selected_label, &pt.label);
        let val_str = format_chart_number(v, unit);
        let color = t.c(tone_token(pt.tone, 0));

        let y_frac = ((scale.domain_max - v) / scale.span).clamp(0.0, 1.0) as f32;
        let pt_y = y_frac * (plot_h - 14.0) + 7.0;
        let stem_top = pt_y.min(zero_y);
        let stem_h = (pt_y - zero_y).abs().max(2.0);
        let dot_size = if is_sel { 10.0 } else { 7.5 };

        let plot_cell = div()
            .relative()
            .w_full()
            .h(px(plot_h))
            .child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .top(px(zero_y))
                    .h(px(1.0))
                    .bg(if scale.has_negative {
                        t.c("border-strong")
                    } else {
                        t.c("border-subtle")
                    }),
            )
            .child(
                row()
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .top(px(stem_top))
                    .h(px(stem_h))
                    .justify_center()
                    .child(
                        div()
                            .w(px(3.0))
                            .h_full()
                            .rounded_full()
                            .bg(color.opacity(if is_sel { 0.35 } else { 0.18 })),
                    ),
            )
            .child(
                row()
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .top(px((pt_y - dot_size * 0.5).clamp(0.0, plot_h - dot_size)))
                    .justify_center()
                    .child(
                        div()
                            .size(px(dot_size))
                            .rounded_full()
                            .bg(color)
                            .border_1()
                            .border_color(t.c("bg-surface"))
                            .when(dimmed, |d| d.opacity(0.42)),
                    ),
            );

        let pt_col = col()
            .id(("rv-gc-pt", base_key + idx as u64))
            .role(Role::Button)
            .aria_label(format!("{}: {val_str}", pt.label))
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(3.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .when(is_sel, |d| d.bg(t.c("control-on-tint")))
            .when(can_pick && !is_sel, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
            .child(
                div()
                    .font_family(opts.code_family)
                    .text_size(px(10.0))
                    .text_color(if is_sel {
                        t.c("thread-ink")
                    } else {
                        t.c("text-secondary")
                    })
                    .child(val_str),
            )
            .child(plot_cell)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .text_size(px(10.5))
                    .font_weight(if is_sel {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_sel {
                        t.c("control-on")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(pt.label.clone()),
            );

        cols_row = cols_row.child(attach_point_click(
            pt_col,
            can_pick,
            is_bound,
            opts.session_ix,
            opts.anchor.map(str::to_owned),
            view_anchor.to_owned(),
            digest.to_owned(),
            chart.id.clone(),
            chart.bind_selected.clone(),
            next,
            opts.focused,
            t,
            cx,
        ));
    }

    col()
        .w_full()
        .min_w_0()
        .gap(px(5.0))
        .child(summary_strip)
        .child(cols_row)
}
