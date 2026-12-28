use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    Div, FontWeight, Hsla, InteractiveElement as _, LineCap, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, point, prelude::FluentBuilder as _, px,
    relative,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    pages::kit::{px_val, stroke_arc_path},
    reply_cards::ReplyCard,
    ui::{Theme, col, row, text_medium, ui_medium},
};

use super::{
    data::{ChangeTone, ChartData, change_of, format_number, with_unit},
    legend_row, series_color, slot_key,
};

const SHARE_MAX_SLICES: usize = 8;

/// Render a horizontal `bar` chart supporting single-series, multi-series,
/// `base:` before/after deltas, negative values with a zero axis, and narrow stacking.
pub(super) fn render_bars(
    card: &ReplyCard,
    data: &ChartData,
    id: usize,
    width: f32,
    mono: &SharedString,
    t: Theme,
) -> Option<Div> {
    if data.series.is_empty() || data.row_count() == 0 || !data.has_any_finite() {
        return None;
    }

    let order = data.sorted_order(card);
    let narrow = width < 380.0;
    let multi = data.series.len() > 1;

    let mut raw_min = 0.0_f64;
    let mut raw_max = 0.0_f64;
    for s in &data.series {
        for &v in s.values.iter().flatten() {
            raw_min = raw_min.min(v);
            raw_max = raw_max.max(v);
        }
    }
    if let Some(goal) = data.goal {
        raw_min = raw_min.min(goal);
        raw_max = raw_max.max(goal);
    }
    if let Some(mn) = data.explicit_min {
        raw_min = raw_min.min(mn);
    }
    if let Some(mx) = data.explicit_max {
        raw_max = raw_max.max(mx);
    }
    if (raw_max - raw_min).abs() < 1e-12 {
        raw_max = 1.0;
    }

    let span = (raw_max - raw_min).max(1e-12);
    let has_negative = raw_min < 0.0;
    let zero_frac = if has_negative {
        ((-raw_min) / span).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let goal_frac = data
        .goal
        .filter(|&g| g >= raw_min && g <= raw_max)
        .map(|g| ((g - raw_min) / span).clamp(0.0, 1.0) as f32);

    // Positive single-series total for optional percentage context in tooltips.
    let single_pos_total: Option<f64> = if !multi && !has_negative {
        let sum: f64 = data.series[0]
            .values
            .iter()
            .flatten()
            .copied()
            .filter(|&v| v > 0.0)
            .sum();
        (sum > 0.0).then_some(sum)
    } else {
        None
    };

    // Detect before/after comparison when `base:` matches one of two series.
    let compare_pair: Option<(usize, usize)> = if data.series.len() == 2 {
        data.base_series.map(|b| (b, 1 - b))
    } else {
        None
    };

    let mut root = col().w_full().min_w_0().gap(px(8.0));

    if multi {
        let items: Vec<(String, Hsla, bool)> = data
            .series
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let is_base = data.base_series == Some(i);
                let color = bar_series_color(i, is_base, data.series.len(), t);
                let label = if is_base {
                    format!("{} ({})", s.name, t.tr("base", "基准"))
                } else {
                    s.name.clone()
                };
                (label, color, false)
            })
            .collect();
        root = root.child(legend_row(&items, false, t));
    }

    // Adaptive label column width on wide screens based on longest row name.
    let max_label_chars = data
        .row_names
        .iter()
        .map(|n| n.chars().count())
        .max()
        .unwrap_or(6);
    let label_w =
        ((max_label_chars as f32) * 7.8 + 14.0).clamp(72.0, (width * 0.34).clamp(88.0, 156.0));
    let val_w = if compare_pair.is_some() { 112.0 } else { 78.0 };

    let mut list = col()
        .w_full()
        .min_w_0()
        .gap(px(if multi { 6.0 } else { 4.0 }));

    for (pos, &r) in order.iter().enumerate() {
        let label = data
            .row_names
            .get(r)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("—");
        let focused = data.focus_row == Some(r);
        let dimmed = data.focus_row.is_some() && !focused;

        let change = compare_pair.and_then(|(base_i, cur_i)| {
            let from = data.series[base_i].values.get(r).copied().flatten()?;
            let to = data.series[cur_i].values.get(r).copied().flatten()?;
            change_of(from, to, &data.unit)
        });

        let tip: SharedString = build_bar_tooltip(
            label,
            r,
            data,
            compare_pair,
            change.as_ref().map(|c| c.text.as_str()),
            single_pos_total,
        )
        .into();

        // Build one track per series in this row.
        let mut tracks = col().w_full().min_w_0().gap(px(3.0));
        let bar_h = if multi { 8.0 } else { 11.0 };

        for (s_idx, s) in data.series.iter().enumerate() {
            let val = s.values.get(r).copied().flatten();
            let is_base = data.base_series == Some(s_idx);
            let mut color = bar_series_color(s_idx, is_base, data.series.len(), t);
            if !multi && val.is_some_and(|v| v < 0.0) {
                color = t.c("tone-red");
            }
            if dimmed {
                color = color.opacity(0.42);
            }

            let track = render_bar_track(
                val,
                raw_min,
                span,
                has_negative,
                zero_frac,
                goal_frac,
                bar_h,
                color,
                t,
            );

            if multi && !narrow && compare_pair.is_none() {
                tracks = tracks.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(6.0))
                        .child(div().flex_1().min_w_0().child(track))
                        .child(
                            div()
                                .flex_none()
                                .w(px(64.0))
                                .text_right()
                                .font_family(mono.clone())
                                .text_size(px(11.0))
                                .text_color(if is_base {
                                    t.c("text-tertiary")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(data.format_opt(val)),
                        ),
                );
            } else {
                tracks = tracks.child(track);
            }
        }

        let primary_val_text = if let Some((base_i, cur_i)) = compare_pair {
            let from = data.series[base_i].values.get(r).copied().flatten();
            let to = data.series[cur_i].values.get(r).copied().flatten();
            format!("{} → {}", data.format_opt(from), data.format_opt(to))
        } else if !multi {
            data.format_opt(data.series[0].values.get(r).copied().flatten())
        } else {
            data.series
                .iter()
                .map(|s| data.format_opt(s.values.get(r).copied().flatten()))
                .collect::<Vec<_>>()
                .join(" / ")
        };

        let delta_badge = change.map(|ch| {
            let (fg, bg) = match ch.tone {
                ChangeTone::Ok => (t.c("tone-green"), t.c("tone-green").opacity(0.12)),
                ChangeTone::Warn => (t.c("tone-amber"), t.c("tone-amber").opacity(0.14)),
                ChangeTone::Neutral => (t.c("text-tertiary"), t.c("bg-subtle")),
            };
            div()
                .flex_none()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(bg)
                .font_family(mono.clone())
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(ch.text)
        });

        let label_el = div()
            .min_w_0()
            .truncate()
            .text_size(px(12.0))
            .font_weight(if focused {
                FontWeight::SEMIBOLD
            } else {
                text_medium(label)
            })
            .text_color(if focused {
                t.c("shell-ink")
            } else if dimmed {
                t.c("text-tertiary")
            } else {
                t.c("text-primary")
            })
            .child(label.to_owned());

        let item = div()
            .id(("rc-chart-bar", slot_key(id, 1, pos)))
            .w_full()
            .min_w_0()
            .px(px(6.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .when(focused, |el| el.bg(t.c("bg-selected")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));

        let item = if narrow {
            item.child(
                col()
                    .w_full()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(px(6.0))
                            .child(label_el.flex_1())
                            .child(
                                row()
                                    .flex_none()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(px(11.5))
                                            .font_weight(if focused {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if focused {
                                                t.c("shell-ink")
                                            } else {
                                                t.c("text-secondary")
                                            })
                                            .child(primary_val_text),
                                    )
                                    .when_some(delta_badge, |r, b| r.child(b)),
                            ),
                    )
                    .child(tracks),
            )
        } else {
            let show_trailing_value = !multi || compare_pair.is_some();
            item.child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(10.0))
                    .child(label_el.flex_none().w(px(label_w)))
                    .child(div().flex_1().min_w_0().child(tracks))
                    .when(show_trailing_value, |el| {
                        el.child(
                            row()
                                .flex_none()
                                .min_w(px(val_w))
                                .justify_end()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .font_family(mono.clone())
                                        .text_size(px(11.5))
                                        .font_weight(if focused {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if focused {
                                            t.c("shell-ink")
                                        } else {
                                            t.c("text-secondary")
                                        })
                                        .child(primary_val_text),
                                )
                                .when_some(delta_badge, |r, b| r.child(b)),
                        )
                    }),
            )
        };

        list = list.child(item);
    }

    root = root.child(list);

    if has_negative || data.goal.is_some() {
        let mut axis_row = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .px(px(6.0))
            .pt(px(2.0))
            .font_family(mono.clone())
            .text_size(px(10.5))
            .text_color(t.c("text-tertiary"));
        axis_row = axis_row.child(data.format_tick(raw_min));
        if has_negative {
            axis_row = axis_row.child("0");
        }
        if let Some(g) = data.goal {
            axis_row = axis_row.child(div().text_color(t.c("attention-dot")).child(format!(
                "{} {}",
                t.tr("Goal", "目标"),
                data.format_val(g)
            )));
        }
        axis_row = axis_row.child(data.format_tick(raw_max));
        root = root.child(axis_row);
    }

    Some(root)
}

#[allow(clippy::too_many_arguments)]
fn render_bar_track(
    val: Option<f64>,
    raw_min: f64,
    span: f64,
    has_negative: bool,
    zero_frac: f32,
    goal_frac: Option<f32>,
    bar_h: f32,
    color: Hsla,
    t: Theme,
) -> Div {
    let mut track = div()
        .relative()
        .w_full()
        .h(px(bar_h))
        .rounded(px(3.5))
        .bg(t.c("bg-subtle"))
        .overflow_hidden();

    if let Some(v) = val {
        let val_frac = ((v - raw_min) / span).clamp(0.0, 1.0) as f32;
        if has_negative {
            let (left_f, width_f) = if v >= 0.0 {
                (zero_frac, (val_frac - zero_frac).max(0.0))
            } else {
                (val_frac, (zero_frac - val_frac).max(0.0))
            };
            if width_f > 0.002 {
                track = track.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(left_f))
                        .w(relative(width_f))
                        .min_w(px(2.0))
                        .when(v >= 0.0, |d| d.rounded_r(px(3.0)))
                        .when(v < 0.0, |d| d.rounded_l(px(3.0)))
                        .bg(color),
                );
            } else {
                track = track.child(
                    div()
                        .absolute()
                        .top(px(1.5))
                        .bottom(px(1.5))
                        .when(zero_frac >= 0.99, |d| d.right_0())
                        .when(zero_frac < 0.99, |d| {
                            d.left(relative(zero_frac)).ml(px(-1.0))
                        })
                        .w(px(2.0))
                        .rounded_full()
                        .bg(color),
                );
            }
        } else {
            let width_f = val_frac.max(0.0);
            if width_f > 0.002 {
                track = track.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(relative(width_f))
                        .min_w(px(3.0))
                        .rounded(px(3.5))
                        .bg(color),
                );
            } else {
                track = track.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(1.5))
                        .bottom(px(1.5))
                        .w(px(2.0))
                        .rounded_full()
                        .bg(color.opacity(0.6)),
                );
            }
        }
    }

    if has_negative {
        track = track.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .when(zero_frac >= 0.99, |d| d.right_0())
                .when(zero_frac < 0.99, |d| d.left(relative(zero_frac)))
                .w(px(1.0))
                .bg(t.c("border-strong")),
        );
    }

    if let Some(gf) = goal_frac {
        track = track.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(gf))
                .w(px(1.5))
                .bg(t.c("attention-dot")),
        );
    }

    track
}

fn bar_series_color(idx: usize, is_base: bool, count: usize, t: Theme) -> Hsla {
    if is_base {
        t.c("text-tertiary").opacity(0.45)
    } else if count == 2 && idx == 1 {
        series_color(0, t)
    } else {
        series_color(idx, t)
    }
}

fn build_bar_tooltip(
    label: &str,
    row_idx: usize,
    data: &ChartData,
    compare_pair: Option<(usize, usize)>,
    change_text: Option<&str>,
    single_pos_total: Option<f64>,
) -> String {
    let mut parts = vec![label.to_owned()];
    if data.series.len() == 1 {
        let val = data.series[0].values.get(row_idx).copied().flatten();
        parts.push(data.format_opt(val));
        if let (Some(v), Some(total)) = (val, single_pos_total)
            && v >= 0.0
            && total > 0.0
        {
            parts.push(format!("{:.1}%", (v / total) * 100.0));
        }
    } else if let Some((base_i, cur_i)) = compare_pair {
        let base_s = &data.series[base_i];
        let cur_s = &data.series[cur_i];
        parts.push(format!(
            "{} {}",
            base_s.name,
            data.format_opt(base_s.values.get(row_idx).copied().flatten())
        ));
        parts.push(format!(
            "{} {}",
            cur_s.name,
            data.format_opt(cur_s.values.get(row_idx).copied().flatten())
        ));
        if let Some(ch) = change_text {
            parts.push(ch.to_owned());
        }
    } else {
        for s in &data.series {
            parts.push(format!(
                "{} {}",
                s.name,
                data.format_opt(s.values.get(row_idx).copied().flatten())
            ));
        }
    }
    parts.join(" · ")
}

struct ShareSlice {
    label: String,
    value: f64,
    share: f64,
    color: Hsla,
    focused: bool,
    detail: Option<String>,
}

/// Check whether a `share` chart has a positive finite total and no negative values.
pub(super) fn share_valid(data: &ChartData) -> bool {
    let Some(series) = data.series.get(data.primary_series_index()) else {
        return false;
    };
    if series.values.iter().flatten().any(|&v| v < 0.0) {
        return false;
    }
    let total: f64 = series
        .values
        .iter()
        .flatten()
        .copied()
        .filter(|&v| v > 0.0)
        .sum();
    total.is_finite() && total > 0.0
}

/// Render a `share` / `pie` / `donut` chart using GPUI vector arcs and an interactive breakdown.
/// Returns `None` if any finite value is negative or the positive total is zero.
pub(super) fn render_share(
    card: &ReplyCard,
    data: &ChartData,
    id: usize,
    width: f32,
    mono: &SharedString,
    t: Theme,
) -> Option<Div> {
    if data.series.is_empty() || data.row_count() == 0 || !share_valid(data) {
        return None;
    }

    let s_idx = data.primary_series_index();
    let series = data.series.get(s_idx)?;

    let order = data.sorted_order(card);
    let mut positive: Vec<(usize, String, f64)> = Vec::new();
    let mut skipped: Vec<(usize, String, Option<f64>)> = Vec::new();

    for &r in &order {
        let label = data
            .row_names
            .get(r)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("—")
            .to_owned();
        match series.values.get(r).copied().flatten() {
            Some(v) if v > 0.0 => positive.push((r, label, v)),
            other => skipped.push((r, label, other)),
        }
    }

    let total: f64 = positive.iter().map(|(_, _, v)| *v).sum();
    if positive.is_empty() || !total.is_finite() || total <= 0.0 {
        return None;
    }

    let mut slices: Vec<ShareSlice> = Vec::new();
    if positive.len() > SHARE_MAX_SLICES {
        // Keep the top slices by value and fold the tail into an "Other" slice.
        let mut by_val = positive.clone();
        by_val.sort_by(|a, b| b.2.total_cmp(&a.2));
        let keep = SHARE_MAX_SLICES - 1;
        for (i, (r, label, val)) in by_val.iter().take(keep).enumerate() {
            slices.push(ShareSlice {
                label: label.clone(),
                value: *val,
                share: *val / total,
                color: series_color(i, t),
                focused: data.focus_row == Some(*r),
                detail: None,
            });
        }
        let rest = &by_val[keep..];
        let rest_sum: f64 = rest.iter().map(|(_, _, v)| *v).sum();
        let rest_names: Vec<String> = rest
            .iter()
            .take(4)
            .map(|(_, l, v)| format!("{l} {}", data.format_val(*v)))
            .collect();
        let more_suffix = if rest.len() > 4 {
            format!(" +{}", rest.len() - 4)
        } else {
            String::new()
        };
        let rest_label = if t.zh {
            format!("其他 ({})", rest.len())
        } else {
            format!("Other ({})", rest.len())
        };
        let rest_focused = rest.iter().any(|(r, _, _)| data.focus_row == Some(*r));
        slices.push(ShareSlice {
            label: rest_label,
            value: rest_sum,
            share: rest_sum / total,
            color: t.c("series-6"),
            focused: rest_focused,
            detail: Some(format!("{}{more_suffix}", rest_names.join(", "))),
        });
    } else {
        for (i, (r, label, val)) in positive.iter().enumerate() {
            slices.push(ShareSlice {
                label: label.clone(),
                value: *val,
                share: *val / total,
                color: series_color(i, t),
                focused: data.focus_row == Some(*r),
                detail: None,
            });
        }
    }

    let has_focus = slices.iter().any(|s| s.focused);
    let stacked = width < 400.0;
    let ring_size = if stacked || width < 460.0 {
        114.0
    } else {
        132.0
    };
    let stroke_w = if ring_size < 120.0 { 16.0 } else { 18.0 };
    let track_bg = t.c("bg-subtle");

    let arc_data: Vec<(f32, Hsla)> = slices
        .iter()
        .map(|s| {
            let color = if has_focus && !s.focused {
                s.color.opacity(0.38)
            } else {
                s.color
            };
            (s.share as f32, color)
        })
        .collect();

    let (center_val, center_sub) = if let Some(f) = slices.iter().find(|s| s.focused) {
        (format_pct(f.share * 100.0), f.label.clone())
    } else {
        let total_text = if data.unit.trim() == "%" && (total - 100.0).abs() < 1.5 {
            "100%".to_owned()
        } else {
            with_unit(&format_number(total, true), &data.unit)
        };
        (total_text, t.tr("Total", "总计").to_owned())
    };

    let donut_tip: SharedString = format!(
        "{}: {} · {}",
        t.tr("Total", "总计"),
        data.format_val(total),
        slices
            .iter()
            .take(3)
            .map(|s| format!("{} {}", s.label, format_pct(s.share * 100.0)))
            .collect::<Vec<_>>()
            .join(" · ")
    )
    .into();

    let donut = div()
        .id(("rc-chart-donut", slot_key(id, 2, 0)))
        .relative()
        .flex_none()
        .size(px(ring_size))
        .tooltip(move |window, cx| Tooltip::new(donut_tip.clone()).build(window, cx))
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let w = px_val(bounds.size.width);
                    let h = px_val(bounds.size.height);
                    let radius = (w.min(h) - stroke_w) * 0.5 - 1.0;
                    if radius <= 4.0 {
                        return;
                    }
                    let center = point(
                        px(px_val(bounds.origin.x) + w * 0.5),
                        px(px_val(bounds.origin.y) + h * 0.5),
                    );
                    if let Some(track) = stroke_arc_path(
                        center,
                        radius,
                        -FRAC_PI_2,
                        TAU - 0.001,
                        stroke_w,
                        LineCap::Butt,
                    ) {
                        window.paint_path(track, track_bg);
                    }
                    let gap = if arc_data.len() > 1 {
                        (1.8 / radius).min(0.06)
                    } else {
                        0.0
                    };
                    let mut cursor = -FRAC_PI_2;
                    for &(share, color) in &arc_data {
                        let raw_sweep = TAU * share;
                        let sweep = if arc_data.len() == 1 {
                            TAU - 0.001
                        } else {
                            (raw_sweep - gap).max(0.025)
                        };
                        if let Some(path) =
                            stroke_arc_path(center, radius, cursor, sweep, stroke_w, LineCap::Butt)
                        {
                            window.paint_path(path, color);
                        }
                        cursor += raw_sweep;
                    }
                },
            )
            .size_full(),
        )
        .child(
            col()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .px(px(stroke_w + 4.0))
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_center()
                        .font_family(mono.clone())
                        .text_size(px(if ring_size < 120.0 { 13.0 } else { 14.5 }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(center_val),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_center()
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(center_sub),
                ),
        );

    let show_mini_bar = width >= 470.0;
    let mut rows_col = col().flex_1().min_w_0().w_full().gap(px(3.0));

    for (idx, slice) in slices.iter().enumerate() {
        let pct = slice.share * 100.0;
        let pct_label = format_pct(pct);
        let val_label = data.format_val(slice.value);
        let tip: SharedString = if let Some(detail) = &slice.detail {
            format!("{} · {val_label} ({pct:.1}%) · {detail}", slice.label)
        } else {
            format!("{} · {val_label} · {pct:.1}%", slice.label)
        }
        .into();

        let dimmed = has_focus && !slice.focused;
        let dot_color = if dimmed {
            slice.color.opacity(0.42)
        } else {
            slice.color
        };

        rows_col = rows_col.child(
            row()
                .id(("rc-chart-share-row", slot_key(id, 2, idx + 1)))
                .w_full()
                .min_w_0()
                .gap(px(8.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .when(slice.focused, |el| el.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(div().flex_none().size(px(8.0)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(if slice.focused {
                            FontWeight::SEMIBOLD
                        } else {
                            ui_medium(t)
                        })
                        .text_color(if slice.focused {
                            t.c("shell-ink")
                        } else if dimmed {
                            t.c("text-tertiary")
                        } else {
                            t.c("text-primary")
                        })
                        .child(slice.label.clone()),
                )
                .when(show_mini_bar, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .w(px(46.0))
                            .h(px(5.0))
                            .rounded_full()
                            .bg(t.c("bg-subtle"))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((slice.share as f32).clamp(0.03, 1.0)))
                                    .rounded_full()
                                    .bg(dot_color),
                            ),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .font_family(mono.clone())
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(val_label),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(42.0))
                        .text_right()
                        .font_family(mono.clone())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if slice.focused {
                            t.c("shell-ink")
                        } else {
                            t.c("text-primary")
                        })
                        .child(pct_label),
                ),
        );
    }

    // Surface zero or missing rows softly so abnormal cells remain visible.
    for (extra_i, (_, label, raw_val)) in skipped.iter().take(3).enumerate() {
        let val_str = data.format_opt(*raw_val);
        let pct_str = if raw_val.is_some() { "0%" } else { "—" };
        let tip: SharedString = format!("{label} · {val_str} · {pct_str}").into();
        rows_col = rows_col.child(
            row()
                .id(("rc-chart-share-skip", slot_key(id, 2, 100 + extra_i)))
                .w_full()
                .min_w_0()
                .gap(px(8.0))
                .px(px(6.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(t.c("bg-hover")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(
                    div()
                        .flex_none()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(t.c("border-strong")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(label.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(mono.clone())
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(val_str),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(42.0))
                        .text_right()
                        .font_family(mono.clone())
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(pct_str),
                ),
        );
    }

    if stacked {
        Some(
            col()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(12.0))
                .child(donut)
                .child(rows_col),
        )
    } else {
        Some(
            row()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(18.0))
                .child(donut)
                .child(rows_col),
        )
    }
}

fn format_pct(pct: f64) -> String {
    if !pct.is_finite() || pct <= 0.0 {
        return "0%".to_owned();
    }
    if pct < 0.1 {
        return "<0.1%".to_owned();
    }
    if pct < 10.0 {
        let s = format!("{pct:.1}");
        format!("{}%", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{}%", pct.round() as u64)
    }
}
