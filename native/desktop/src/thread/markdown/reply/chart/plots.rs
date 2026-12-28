use gpui::{
    Bounds, Corners, Div, FontWeight, Hsla, InteractiveElement as _, LineCap, LineJoin,
    ParentElement as _, PathBuilder, PathStyle, SharedString, StatefulInteractiveElement as _,
    StrokeOptions, Styled as _, div, fill, linear_color_stop, linear_gradient, point,
    prelude::FluentBuilder as _, px, quad, relative, size,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    pages::kit::px_val,
    ui::{Theme, col, row},
};

use super::{
    data::{
        ChartData, ScatterData, change_of, finite_runs, format_number, monotone_cubic_segments,
        nice_ticks, with_unit, x_label_visible,
    },
    legend_row, series_color, slot_key,
};

fn plot_series_color(idx: usize, is_base: bool, count: usize, t: Theme) -> Hsla {
    if is_base {
        t.c("text-tertiary").opacity(0.45)
    } else if count == 2 && idx == 1 {
        series_color(0, t)
    } else {
        series_color(idx, t)
    }
}

/// Render vertical `column` (grouped) or `stacked` (positive/negative diverging stack) charts.
pub(super) fn render_columns(
    data: &ChartData,
    stacked: bool,
    id: usize,
    width: f32,
    mono: &SharedString,
    t: Theme,
) -> Option<Div> {
    let n = data.row_count();
    let m = data.series.len();
    if n == 0 || m == 0 || !data.has_any_finite() {
        return None;
    }

    let narrow = width < 400.0;
    let mut raw_min = 0.0_f64;
    let mut raw_max = 0.0_f64;

    if stacked {
        for r in 0..n {
            let mut pos_sum = 0.0;
            let mut neg_sum = 0.0;
            for s in &data.series {
                if let Some(v) = s.values.get(r).copied().flatten() {
                    if v >= 0.0 {
                        pos_sum += v;
                    } else {
                        neg_sum += v;
                    }
                }
            }
            raw_min = raw_min.min(neg_sum);
            raw_max = raw_max.max(pos_sum);
        }
    } else {
        for s in &data.series {
            for &v in s.values.iter().flatten() {
                raw_min = raw_min.min(v);
                raw_max = raw_max.max(v);
            }
        }
    }

    if let Some(g) = data.goal {
        raw_min = raw_min.min(g);
        raw_max = raw_max.max(g);
    }
    if let Some(mn) = data.explicit_min {
        raw_min = raw_min.min(mn);
    }
    if let Some(mx) = data.explicit_max {
        raw_max = raw_max.max(mx);
    }

    let ticks = nice_ticks(raw_min, raw_max, if narrow { 3 } else { 4 }, true);
    let y_min = *ticks.first().unwrap_or(&0.0);
    let y_max = *ticks.last().unwrap_or(&1.0);
    let y_span = (y_max - y_min).max(1e-12);
    let y_frac = move |v: f64| ((y_max - v) / y_span).clamp(0.0, 1.0) as f32;
    let zero_frac = y_frac(0.0);
    let has_negative = y_min < -1e-12;

    let max_tick_chars = ticks
        .iter()
        .map(|&v| data.format_tick(v).chars().count())
        .max()
        .unwrap_or(3);
    let pad_left = ((max_tick_chars as f32) * 6.8 + 14.0).clamp(36.0, 74.0);
    let pad_right = 8.0_f32;
    let pad_top = if data.mark.is_some() { 26.0 } else { 18.0 };
    let pad_bottom = 24.0_f32;
    let plot_h = if narrow { 154.0 } else { 182.0 };
    let total_h = pad_top + plot_h + pad_bottom;

    let mut root = col().w_full().min_w_0().gap(px(8.0));

    // Top bar: legend and optional unit tag.
    let show_unit_tag =
        !data.unit.is_empty() && !matches!(data.unit.trim(), "%" | "$" | "€" | "£" | "¥" | "￥");
    if m > 1 || show_unit_tag {
        let mut header = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .items_center()
            .gap(px(8.0))
            .flex_wrap();
        if m > 1 {
            let items: Vec<(String, Hsla, bool)> = data
                .series
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let is_base = !stacked && data.base_series == Some(i);
                    let color = plot_series_color(i, is_base, m, t);
                    let label = if is_base {
                        format!("{} ({})", s.name, t.tr("base", "基准"))
                    } else {
                        s.name.clone()
                    };
                    (label, color, false)
                })
                .collect();
            header = header.child(legend_row(&items, false, t));
        }
        if show_unit_tag {
            header = header.child(
                div()
                    .ml_auto()
                    .font_family(mono.clone())
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(data.unit.clone()),
            );
        }
        root = root.child(header);
    }

    let compare_pair: Option<(usize, usize)> = if !stacked && m == 2 {
        data.base_series.map(|b| (b, 1 - b))
    } else {
        None
    };

    // Peak row index for a clean callout when bars are dense or multi-series.
    let peak_row = (0..n)
        .filter_map(|r| {
            let top_v = if stacked {
                let mut sum = 0.0;
                let mut any = false;
                for s in &data.series {
                    if let Some(v) = s.values.get(r).copied().flatten() {
                        any = true;
                        if v > 0.0 {
                            sum += v;
                        }
                    }
                }
                any.then_some(sum)
            } else {
                data.series
                    .iter()
                    .filter_map(|s| s.values.get(r).copied().flatten())
                    .reduce(f64::max)
            };
            top_v.map(|v| (r, v))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(r, _)| r);

    // Prepare canvas paint payload.
    let series_colors: Vec<Hsla> = (0..m)
        .map(|i| {
            let is_base = !stacked && data.base_series == Some(i);
            plot_series_color(i, is_base, m, t)
        })
        .collect();
    let grid_ticks: Vec<(f32, bool)> = ticks.iter().map(|&v| (y_frac(v), v.abs() < 1e-9)).collect();
    let series_vals: Vec<Vec<Option<f64>>> = data.series.iter().map(|s| s.values.clone()).collect();
    let focus_row = data.focus_row;
    let mark_idx = data.mark.as_ref().map(|mk| mk.index);
    let goal_frac = data.goal.filter(|&g| g >= y_min && g <= y_max).map(y_frac);
    let grid_subtle = t.c("border-subtle");
    let grid_zero = if has_negative {
        t.c("border-strong")
    } else {
        t.c("border-default")
    };
    let neg_single_color = t.c("tone-red");
    let accent_mark = t.c("attention-dot");

    let canvas_layer = div()
        .absolute()
        .left(px(pad_left))
        .right(px(pad_right))
        .top(px(pad_top))
        .h(px(plot_h))
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let ox = px_val(bounds.origin.x);
                    let oy = px_val(bounds.origin.y);
                    let w = px_val(bounds.size.width);
                    let h = px_val(bounds.size.height);
                    if w <= 2.0 || h <= 4.0 {
                        return;
                    }

                    // Horizontal gridlines.
                    for &(yf, is_zero) in &grid_ticks {
                        let y = oy + yf * h;
                        let line_h = if is_zero { 1.2 } else { 1.0 };
                        let rect = Bounds::new(point(px(ox), px(y)), size(px(w), px(line_h)));
                        window
                            .paint_quad(fill(rect, if is_zero { grid_zero } else { grid_subtle }));
                    }

                    // Optional mark vertical dashed line.
                    if let Some(mi) = mark_idx {
                        let mx = ox + ((mi as f32 + 0.5) / n as f32) * w;
                        let mut pb = PathBuilder::stroke(px(1.2)).dash_array(&[px(3.5), px(3.0)]);
                        pb.move_to(point(px(mx), px(oy)));
                        pb.line_to(point(px(mx), px(oy + h)));
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, accent_mark.opacity(0.75));
                        }
                    }

                    let slot_w = w / (n as f32);
                    let y0 = oy + zero_frac * h;

                    if stacked {
                        let bar_w = (slot_w * 0.58).clamp(4.0, 38.0);
                        for r in 0..n {
                            let bx = ox + (r as f32) * slot_w + (slot_w - bar_w) * 0.5;
                            let dimmed = focus_row.is_some() && focus_row != Some(r);

                            let mut pos_segs = Vec::new();
                            let mut neg_segs = Vec::new();
                            for (s_idx, vals) in series_vals.iter().enumerate() {
                                if let Some(v) = vals.get(r).copied().flatten() {
                                    if v > 1e-12 {
                                        pos_segs.push((s_idx, v));
                                    } else if v < -1e-12 {
                                        neg_segs.push((s_idx, v));
                                    }
                                }
                            }

                            let mut acc = 0.0;
                            let pos_len = pos_segs.len();
                            for (k, (s_idx, v)) in pos_segs.into_iter().enumerate() {
                                let y_bottom = oy + y_frac(acc) * h;
                                acc += v;
                                let y_top = oy + y_frac(acc) * h;
                                let gap = if k > 0 && (y_bottom - y_top) > 3.0 {
                                    1.0
                                } else {
                                    0.0
                                };
                                let bh = (y_bottom - y_top - gap).max(1.2);
                                let rect =
                                    Bounds::new(point(px(bx), px(y_top)), size(px(bar_w), px(bh)));
                                let rad = if k + 1 == pos_len {
                                    (3.5_f32).min(bar_w * 0.45).min(bh * 0.5)
                                } else {
                                    0.0
                                };
                                let corners = Corners {
                                    top_left: px(rad),
                                    top_right: px(rad),
                                    bottom_left: px(0.0),
                                    bottom_right: px(0.0),
                                };
                                let mut c = series_colors[s_idx];
                                if dimmed {
                                    c = c.opacity(0.42);
                                }
                                window.paint_quad(fill(rect, c).corner_radii(corners));
                            }

                            let mut acc_neg = 0.0;
                            let neg_len = neg_segs.len();
                            for (k, (s_idx, v)) in neg_segs.into_iter().enumerate() {
                                let y_top = oy + y_frac(acc_neg) * h;
                                acc_neg += v;
                                let y_bottom = oy + y_frac(acc_neg) * h;
                                let gap = if k > 0 && (y_bottom - y_top) > 3.0 {
                                    1.0
                                } else {
                                    0.0
                                };
                                let bh = (y_bottom - y_top - gap).max(1.2);
                                let rect = Bounds::new(
                                    point(px(bx), px(y_top + gap)),
                                    size(px(bar_w), px(bh)),
                                );
                                let rad = if k + 1 == neg_len {
                                    (3.5_f32).min(bar_w * 0.45).min(bh * 0.5)
                                } else {
                                    0.0
                                };
                                let corners = Corners {
                                    top_left: px(0.0),
                                    top_right: px(0.0),
                                    bottom_left: px(rad),
                                    bottom_right: px(rad),
                                };
                                let mut c = series_colors[s_idx];
                                if dimmed {
                                    c = c.opacity(0.42);
                                }
                                window.paint_quad(fill(rect, c).corner_radii(corners));
                            }
                        }
                    } else {
                        let group_ratio = if m > 1 { 0.72 } else { 0.56 };
                        let group_max = if m > 1 { 56.0 } else { 36.0 };
                        let group_w = (slot_w * group_ratio).clamp(4.0, group_max);
                        let inner_gap = if m > 1 {
                            (group_w * 0.08).clamp(1.5, 4.0)
                        } else {
                            0.0
                        };
                        let bar_w = ((group_w - inner_gap * (m.saturating_sub(1) as f32))
                            / (m as f32))
                            .max(2.0);
                        let used_w = bar_w * (m as f32) + inner_gap * (m.saturating_sub(1) as f32);

                        for r in 0..n {
                            let group_left = ox + (r as f32) * slot_w + (slot_w - used_w) * 0.5;
                            let dimmed = focus_row.is_some() && focus_row != Some(r);

                            for (s_idx, vals) in series_vals.iter().enumerate() {
                                let Some(v) = vals.get(r).copied().flatten() else {
                                    continue;
                                };
                                let bx = group_left + (s_idx as f32) * (bar_w + inner_gap);
                                let mut c = if m == 1 && v < 0.0 {
                                    neg_single_color
                                } else {
                                    series_colors[s_idx]
                                };
                                if dimmed {
                                    c = c.opacity(0.42);
                                }

                                if v.abs() < 1e-12 {
                                    let rect = Bounds::new(
                                        point(px(bx), px(y0 - 1.0)),
                                        size(px(bar_w), px(2.0)),
                                    );
                                    window.paint_quad(
                                        fill(rect, c.opacity(0.65)).corner_radii(px(1.0)),
                                    );
                                } else if v > 0.0 {
                                    let y_top = oy + y_frac(v) * h;
                                    let bh = (y0 - y_top).max(2.0);
                                    let rad = (3.5_f32).min(bar_w * 0.45).min(bh * 0.5);
                                    let rect = Bounds::new(
                                        point(px(bx), px(y0 - bh)),
                                        size(px(bar_w), px(bh)),
                                    );
                                    let corners = Corners {
                                        top_left: px(rad),
                                        top_right: px(rad),
                                        bottom_left: px(0.0),
                                        bottom_right: px(0.0),
                                    };
                                    window.paint_quad(fill(rect, c).corner_radii(corners));
                                } else {
                                    let y_bot = oy + y_frac(v) * h;
                                    let bh = (y_bot - y0).max(2.0);
                                    let rad = (3.5_f32).min(bar_w * 0.45).min(bh * 0.5);
                                    let rect =
                                        Bounds::new(point(px(bx), px(y0)), size(px(bar_w), px(bh)));
                                    let corners = Corners {
                                        top_left: px(0.0),
                                        top_right: px(0.0),
                                        bottom_left: px(rad),
                                        bottom_right: px(rad),
                                    };
                                    window.paint_quad(fill(rect, c).corner_radii(corners));
                                }
                            }
                        }
                    }

                    // Optional goal horizontal dashed reference line.
                    if let Some(gf) = goal_frac {
                        let gy = oy + gf * h;
                        let mut pb = PathBuilder::stroke(px(1.3)).dash_array(&[px(4.0), px(3.0)]);
                        pb.move_to(point(px(ox), px(gy)));
                        pb.line_to(point(px(ox + w), px(gy)));
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, accent_mark);
                        }
                    }
                },
            )
            .size_full(),
        );

    let mut plot = div().relative().w_full().h(px(total_h)).child(canvas_layer);

    // Y-axis tick labels.
    for &tick in &ticks {
        let y = pad_top + y_frac(tick) * plot_h;
        let is_zero = tick.abs() < 1e-9;
        plot = plot.child(
            div()
                .absolute()
                .left_0()
                .w(px(pad_left - 8.0))
                .top(px(y - 7.0))
                .text_right()
                .whitespace_nowrap()
                .font_family(mono.clone())
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(if is_zero && has_negative {
                    t.c("text-secondary")
                } else {
                    t.c("text-tertiary")
                })
                .child(data.format_tick(tick)),
        );
    }

    // Mark callout pill.
    if let Some(mk) = &data.mark {
        let frac = ((mk.index as f32 + 0.5) / n as f32).clamp(0.0, 1.0);
        let text = if mk.note.is_empty() {
            mk.label.clone()
        } else {
            mk.note.clone()
        };
        let pill = div()
            .px(px(6.0))
            .py(px(1.5))
            .rounded(px(4.0))
            .bg(t.c("attention-dot").opacity(0.14))
            .border_1()
            .border_color(t.c("attention-dot").opacity(0.32))
            .text_size(px(10.0))
            .line_height(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("attention-dot"))
            .whitespace_nowrap()
            .child(text);
        let pill_box = if frac > 0.65 {
            div()
                .absolute()
                .top(px(2.0))
                .right(px(pad_right))
                .child(pill)
        } else {
            div()
                .absolute()
                .top(px(2.0))
                .left(px(pad_left))
                .right(px(pad_right))
                .h(px(18.0))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(relative((frac - 0.06).max(0.0)))
                        .child(pill),
                )
        };
        plot = plot.child(pill_box);
    }

    // Goal badge.
    if let (Some(g), Some(gf)) = (data.goal, goal_frac) {
        let gy = (pad_top + gf * plot_h - 16.0).max(2.0);
        plot = plot.child(
            div()
                .absolute()
                .right(px(pad_right + 2.0))
                .top(px(gy))
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(3.5))
                .bg(t.c("bg-surface").opacity(0.92))
                .font_family(mono.clone())
                .text_size(px(9.5))
                .text_color(t.c("attention-dot"))
                .child(format!("{} {}", t.tr("Goal", "目标"), data.format_val(g))),
        );
    }

    // Interactive category hover slots + X-axis labels + selective value callouts.
    let usable_w = (width - pad_left - pad_right).max(120.0);
    let max_x_labels =
        ((usable_w / if narrow { 56.0 } else { 66.0 }).floor() as usize).clamp(2, 10);
    let show_all_values = !stacked && m == 1 && n <= 8 && usable_w / (n as f32) >= 38.0;

    let mut slots = row()
        .absolute()
        .left(px(pad_left))
        .right(px(pad_right))
        .top(px(pad_top))
        .bottom_0();

    for r in 0..n {
        let label = data
            .row_names
            .get(r)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("—");
        let focused = data.focus_row == Some(r);
        let is_marked = mark_idx == Some(r);
        let show_x = x_label_visible(r, n, max_x_labels, mark_idx.or(data.focus_row));

        let tip: SharedString =
            build_column_tooltip(label, r, data, stacked, compare_pair, t).into();

        // Optional inline value callout for uncluttered single-series or peak stack.
        let value_callout: Option<(f32, String)> = if show_all_values {
            data.series[0].values.get(r).copied().flatten().map(|v| {
                let vy = y_frac(v) * plot_h;
                let top = if v >= 0.0 {
                    (vy - 15.0).max(-14.0)
                } else {
                    (vy + 2.0).min(plot_h - 12.0)
                };
                (top, data.format_tick(v))
            })
        } else if peak_row == Some(r) && !show_all_values {
            let peak_val = if stacked {
                let sum: f64 = data
                    .series
                    .iter()
                    .filter_map(|s| s.values.get(r).copied().flatten())
                    .filter(|&v| v > 0.0)
                    .sum();
                (sum > 0.0).then_some(sum)
            } else {
                data.series
                    .iter()
                    .filter_map(|s| s.values.get(r).copied().flatten())
                    .reduce(f64::max)
            };
            peak_val.map(|v| ((y_frac(v) * plot_h - 15.0).max(-14.0), data.format_tick(v)))
        } else {
            None
        };

        let slot = div()
            .id(("rc-chart-col", slot_key(id, 3, r)))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(4.0))
            .when(focused, |el| el.bg(t.c("bg-selected").opacity(0.45)))
            .hover(|s| s.bg(t.c("bg-hover")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when_some(value_callout, |el, (top_y, txt)| {
                el.child(
                    div()
                        .absolute()
                        .left(px(-20.0))
                        .right(px(-20.0))
                        .top(px(top_y))
                        .text_center()
                        .whitespace_nowrap()
                        .font_family(mono.clone())
                        .text_size(px(10.0))
                        .font_weight(if focused || peak_row == Some(r) {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if focused {
                            t.c("shell-ink")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(txt),
                )
            })
            .when(show_x, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(-24.0))
                        .right(px(-24.0))
                        .bottom(px(2.0))
                        .h(px(16.0))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .max_w(px(76.0))
                                .truncate()
                                .text_center()
                                .text_size(px(10.5))
                                .line_height(px(16.0))
                                .font_weight(if focused || is_marked {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_marked {
                                    t.c("attention-dot")
                                } else if focused {
                                    t.c("shell-ink")
                                } else {
                                    t.c("text-tertiary")
                                })
                                .child(label.to_owned()),
                        ),
                )
            });

        slots = slots.child(slot);
    }

    plot = plot.child(slots);
    root = root.child(plot);
    Some(root)
}

fn build_column_tooltip(
    label: &str,
    row_idx: usize,
    data: &ChartData,
    stacked: bool,
    compare_pair: Option<(usize, usize)>,
    t: Theme,
) -> String {
    let mut parts = vec![label.to_owned()];
    if let Some(mk) = &data.mark
        && mk.index == row_idx
        && !mk.note.is_empty()
    {
        parts.push(mk.note.clone());
    }

    if stacked {
        let mut net = 0.0;
        let mut all_pos = true;
        let mut all_neg = true;
        let mut any = false;
        for s in &data.series {
            if let Some(v) = s.values.get(row_idx).copied().flatten() {
                any = true;
                net += v;
                if v < 0.0 {
                    all_pos = false;
                }
                if v > 0.0 {
                    all_neg = false;
                }
            }
        }
        let same_sign = (all_pos || all_neg) && net.abs() > 1e-12;
        for s in &data.series {
            let val = s.values.get(row_idx).copied().flatten();
            if let Some(v) = val {
                if same_sign && data.series.len() > 1 {
                    let pct = (v.abs() / net.abs()) * 100.0;
                    parts.push(format!("{} {} ({pct:.0}%)", s.name, data.format_val(v)));
                } else {
                    parts.push(format!("{} {}", s.name, data.format_val(v)));
                }
            } else {
                parts.push(format!("{} —", s.name));
            }
        }
        if any && data.series.len() > 1 {
            let sum_lbl = if all_pos || all_neg {
                t.tr("Total", "合计")
            } else {
                t.tr("Net", "净值")
            };
            parts.push(format!("{sum_lbl} {}", data.format_val(net)));
        }
    } else if data.series.len() == 1 {
        parts.push(data.format_opt(data.series[0].values.get(row_idx).copied().flatten()));
    } else if let Some((base_i, cur_i)) = compare_pair {
        let from = data.series[base_i].values.get(row_idx).copied().flatten();
        let to = data.series[cur_i].values.get(row_idx).copied().flatten();
        parts.push(format!(
            "{} {}",
            data.series[base_i].name,
            data.format_opt(from)
        ));
        parts.push(format!(
            "{} {}",
            data.series[cur_i].name,
            data.format_opt(to)
        ));
        if let (Some(a), Some(b)) = (from, to)
            && let Some(ch) = change_of(a, b, &data.unit)
        {
            parts.push(ch.text);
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

/// Render multi-series smooth vector `line` and `area` charts with gap breaking,
/// monotone cubic splines, negative zero-baseline support, mark callouts, and hover crosshairs.
pub(super) fn render_lines(
    data: &ChartData,
    area: bool,
    id: usize,
    width: f32,
    mono: &SharedString,
    t: Theme,
) -> Option<Div> {
    let n = data.row_count();
    let m = data.series.len();
    if n == 0 || m == 0 || !data.has_any_finite() {
        return None;
    }

    let narrow = width < 400.0;
    let mut raw_min = f64::INFINITY;
    let mut raw_max = f64::NEG_INFINITY;
    for s in &data.series {
        for &v in s.values.iter().flatten() {
            raw_min = raw_min.min(v);
            raw_max = raw_max.max(v);
        }
    }
    if !raw_min.is_finite() || !raw_max.is_finite() {
        return None;
    }
    if let Some(g) = data.goal {
        raw_min = raw_min.min(g);
        raw_max = raw_max.max(g);
    }
    if let Some(mn) = data.explicit_min {
        raw_min = raw_min.min(mn);
    }
    if let Some(mx) = data.explicit_max {
        raw_max = raw_max.max(mx);
    }

    let anchor_zero = area
        || (raw_min < 0.0 && raw_max > 0.0)
        || (raw_min >= 0.0 && raw_max > 0.0 && raw_min <= raw_max * 0.35)
        || (raw_max <= 0.0 && raw_min < 0.0 && raw_max >= raw_min * 0.35);

    let ticks = nice_ticks(raw_min, raw_max, if narrow { 3 } else { 4 }, anchor_zero);
    let y_min = *ticks.first().unwrap_or(&0.0);
    let y_max = *ticks.last().unwrap_or(&1.0);
    let y_span = (y_max - y_min).max(1e-12);
    let y_frac = move |v: f64| ((y_max - v) / y_span).clamp(0.0, 1.0) as f32;
    let x_frac = move |idx: usize| -> f32 {
        if n <= 1 {
            0.5
        } else {
            (idx as f32) / ((n - 1) as f32)
        }
    };
    let zero_frac = y_frac(0.0);
    let crosses_zero = y_min < -1e-12 && y_max > 1e-12;

    let max_tick_chars = ticks
        .iter()
        .map(|&v| data.format_tick(v).chars().count())
        .max()
        .unwrap_or(3);
    let pad_left = ((max_tick_chars as f32) * 6.8 + 14.0).clamp(36.0, 74.0);
    let pad_right = 12.0_f32;
    let x_inset = 10.0_f32;
    let pad_top = if data.mark.is_some() { 26.0 } else { 14.0 };
    let pad_bottom = 24.0_f32;
    let plot_h = if narrow { 156.0 } else { 186.0 };
    let total_h = pad_top + plot_h + pad_bottom;

    let mut root = col().w_full().min_w_0().gap(px(8.0));

    let show_unit_tag =
        !data.unit.is_empty() && !matches!(data.unit.trim(), "%" | "$" | "€" | "£" | "¥" | "￥");
    if m > 1 || show_unit_tag {
        let mut header = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .items_center()
            .gap(px(8.0))
            .flex_wrap();
        if m > 1 {
            let items: Vec<(String, Hsla, bool)> = data
                .series
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let is_base = data.base_series == Some(i);
                    let color = plot_series_color(i, is_base, m, t);
                    let label = if is_base {
                        format!("{} ({})", s.name, t.tr("base", "基准"))
                    } else {
                        s.name.clone()
                    };
                    (label, color, is_base)
                })
                .collect();
            header = header.child(legend_row(&items, true, t));
        }
        if show_unit_tag {
            header = header.child(
                div()
                    .ml_auto()
                    .font_family(mono.clone())
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(data.unit.clone()),
            );
        }
        root = root.child(header);
    }

    let series_colors: Vec<Hsla> = (0..m)
        .map(|i| {
            let is_base = data.base_series == Some(i);
            plot_series_color(i, is_base, m, t)
        })
        .collect();
    let series_runs: Vec<(usize, bool, Vec<Vec<(usize, f64)>>)> = data
        .series
        .iter()
        .enumerate()
        .map(|(i, s)| (i, data.base_series == Some(i), finite_runs(&s.values)))
        .collect();

    let grid_ticks: Vec<(f32, bool)> = ticks.iter().map(|&v| (y_frac(v), v.abs() < 1e-9)).collect();
    let mark_idx = data.mark.as_ref().map(|mk| mk.index);
    let focus_row = data.focus_row;
    let focus_series = data.focus_series;
    let goal_frac = data.goal.filter(|&g| g >= y_min && g <= y_max).map(y_frac);

    let grid_subtle = t.c("border-subtle");
    let grid_zero = if crosses_zero {
        t.c("border-strong")
    } else {
        t.c("border-default")
    };
    let surface_bg = t.c("bg-surface");
    let accent_mark = t.c("attention-dot");
    let show_all_dots = n <= 18;

    let canvas_layer = div()
        .absolute()
        .left(px(pad_left))
        .right(px(pad_right))
        .top(px(pad_top))
        .h(px(plot_h))
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let ox = px_val(bounds.origin.x);
                    let oy = px_val(bounds.origin.y);
                    let w = px_val(bounds.size.width);
                    let h = px_val(bounds.size.height);
                    if w <= 4.0 || h <= 4.0 {
                        return;
                    }
                    let inner_x = ox + x_inset;
                    let inner_w = (w - x_inset * 2.0).max(1.0);
                    let px_x = |idx: usize| inner_x + x_frac(idx) * inner_w;
                    let px_y = |v: f64| oy + y_frac(v) * h;
                    let y_base = oy + zero_frac * h;

                    // Horizontal gridlines.
                    for &(yf, is_zero) in &grid_ticks {
                        let y = oy + yf * h;
                        let line_h = if is_zero { 1.2 } else { 1.0 };
                        let rect = Bounds::new(point(px(ox), px(y)), size(px(w), px(line_h)));
                        window
                            .paint_quad(fill(rect, if is_zero { grid_zero } else { grid_subtle }));
                    }

                    // Mark vertical dashed line.
                    if let Some(mi) = mark_idx {
                        let mx = px_x(mi);
                        let mut pb = PathBuilder::stroke(px(1.2)).dash_array(&[px(3.5), px(3.0)]);
                        pb.move_to(point(px(mx), px(oy)));
                        pb.line_to(point(px(mx), px(oy + h)));
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, accent_mark.opacity(0.75));
                        }
                    }

                    // Goal horizontal dashed line.
                    if let Some(gf) = goal_frac {
                        let gy = oy + gf * h;
                        let mut pb = PathBuilder::stroke(px(1.3)).dash_array(&[px(4.0), px(3.0)]);
                        pb.move_to(point(px(ox), px(gy)));
                        pb.line_to(point(px(ox + w), px(gy)));
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, accent_mark);
                        }
                    }

                    // Paint area fills back-to-front first so strokes always sit crisply above fills.
                    if area {
                        let fill_hi = if m > 1 { 0.20 } else { 0.28 };
                        let fill_lo = if m > 1 { 0.02 } else { 0.03 };
                        for (s_idx, _is_base, runs) in series_runs.iter().rev() {
                            let dimmed = focus_series.is_some() && focus_series != Some(*s_idx);
                            let color = if dimmed {
                                series_colors[*s_idx].opacity(0.45)
                            } else {
                                series_colors[*s_idx]
                            };
                            for run in runs {
                                if run.len() < 2 {
                                    continue;
                                }
                                let pts: Vec<(f32, f32)> =
                                    run.iter().map(|&(idx, v)| (px_x(idx), px_y(v))).collect();
                                let segs = monotone_cubic_segments(&pts);
                                let mut pb = PathBuilder::fill();
                                pb.move_to(point(px(pts[0].0), px(y_base)));
                                pb.line_to(point(px(pts[0].0), px(pts[0].1)));
                                for seg in &segs {
                                    pb.cubic_bezier_to(
                                        point(px(seg.p1.0), px(seg.p1.1)),
                                        point(px(seg.c1.0), px(seg.c1.1)),
                                        point(px(seg.c2.0), px(seg.c2.1)),
                                    );
                                }
                                let last = pts[pts.len() - 1];
                                pb.line_to(point(px(last.0), px(y_base)));
                                pb.close();
                                if let Ok(path) = pb.build() {
                                    if crosses_zero {
                                        window.paint_path(path, color.opacity(fill_hi * 0.72));
                                    } else {
                                        let angle = if y_max <= 1e-12 { 0.0 } else { 180.0 };
                                        window.paint_path(
                                            path,
                                            linear_gradient(
                                                angle,
                                                linear_color_stop(color.opacity(fill_hi), 0.0),
                                                linear_color_stop(color.opacity(fill_lo), 1.0),
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }

                    // Paint smooth strokes and point markers.
                    for (s_idx, is_base, runs) in series_runs.iter().rev() {
                        let dimmed = focus_series.is_some() && focus_series != Some(*s_idx);
                        let color = if dimmed {
                            series_colors[*s_idx].opacity(0.38)
                        } else {
                            series_colors[*s_idx]
                        };
                        let stroke_w = if *is_base { 1.6 } else { 2.0 };

                        for run in runs {
                            let pts: Vec<(f32, f32)> =
                                run.iter().map(|&(idx, v)| (px_x(idx), px_y(v))).collect();

                            if pts.len() >= 2 {
                                let segs = monotone_cubic_segments(&pts);
                                let mut pb = if *is_base {
                                    PathBuilder::stroke(px(stroke_w))
                                        .dash_array(&[px(4.5), px(3.0)])
                                } else {
                                    PathBuilder::stroke(px(stroke_w)).with_style(PathStyle::Stroke(
                                        StrokeOptions {
                                            line_width: stroke_w,
                                            line_cap: LineCap::Round,
                                            line_join: LineJoin::Round,
                                            miter_limit: 4.0,
                                        },
                                    ))
                                };
                                pb.move_to(point(px(pts[0].0), px(pts[0].1)));
                                for seg in &segs {
                                    pb.cubic_bezier_to(
                                        point(px(seg.p1.0), px(seg.p1.1)),
                                        point(px(seg.c1.0), px(seg.c1.1)),
                                        point(px(seg.c2.0), px(seg.c2.1)),
                                    );
                                }
                                if let Ok(path) = pb.build() {
                                    window.paint_path(path, color);
                                }
                            }

                            let isolated = run.len() == 1;
                            for (k, &(row_idx, _)) in run.iter().enumerate() {
                                let is_marked = mark_idx == Some(row_idx);
                                let is_focused = focus_row == Some(row_idx);
                                let is_edge = k == 0 || k + 1 == run.len();
                                if !(show_all_dots
                                    || isolated
                                    || is_marked
                                    || is_focused
                                    || is_edge)
                                {
                                    continue;
                                }
                                let (cx_p, cy_p) = pts[k];
                                if is_marked || is_focused || isolated {
                                    let halo_r = 6.5_f32;
                                    let halo = Bounds::new(
                                        point(px(cx_p - halo_r), px(cy_p - halo_r)),
                                        size(px(halo_r * 2.0), px(halo_r * 2.0)),
                                    );
                                    let dot_c = if is_marked { accent_mark } else { color };
                                    window.paint_quad(
                                        fill(halo, dot_c.opacity(0.18)).corner_radii(px(halo_r)),
                                    );
                                    let r = 3.8_f32;
                                    let dot = Bounds::new(
                                        point(px(cx_p - r), px(cy_p - r)),
                                        size(px(r * 2.0), px(r * 2.0)),
                                    );
                                    window.paint_quad(quad(
                                        dot,
                                        px(r),
                                        dot_c,
                                        px(1.5),
                                        surface_bg,
                                        Default::default(),
                                    ));
                                } else {
                                    let r = 3.0_f32;
                                    let dot = Bounds::new(
                                        point(px(cx_p - r), px(cy_p - r)),
                                        size(px(r * 2.0), px(r * 2.0)),
                                    );
                                    window.paint_quad(quad(
                                        dot,
                                        px(r),
                                        surface_bg,
                                        px(1.7),
                                        color,
                                        Default::default(),
                                    ));
                                }
                            }
                        }
                    }
                },
            )
            .size_full(),
        );

    let mut plot = div().relative().w_full().h(px(total_h)).child(canvas_layer);

    // Y-axis tick labels.
    for &tick in &ticks {
        let y = pad_top + y_frac(tick) * plot_h;
        let is_zero = tick.abs() < 1e-9;
        plot = plot.child(
            div()
                .absolute()
                .left_0()
                .w(px(pad_left - 8.0))
                .top(px(y - 7.0))
                .text_right()
                .whitespace_nowrap()
                .font_family(mono.clone())
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(if is_zero && crosses_zero {
                    t.c("text-secondary")
                } else {
                    t.c("text-tertiary")
                })
                .child(data.format_tick(tick)),
        );
    }

    // Mark callout pill.
    if let Some(mk) = &data.mark {
        let frac = x_frac(mk.index);
        let text = if mk.note.is_empty() {
            mk.label.clone()
        } else {
            mk.note.clone()
        };
        let pill = div()
            .px(px(6.0))
            .py(px(1.5))
            .rounded(px(4.0))
            .bg(t.c("attention-dot").opacity(0.14))
            .border_1()
            .border_color(t.c("attention-dot").opacity(0.32))
            .text_size(px(10.0))
            .line_height(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("attention-dot"))
            .whitespace_nowrap()
            .child(text);
        let pill_box = if frac > 0.65 {
            div()
                .absolute()
                .top(px(2.0))
                .right(px(pad_right))
                .child(pill)
        } else {
            div()
                .absolute()
                .top(px(2.0))
                .left(px(pad_left + x_inset))
                .right(px(pad_right + x_inset))
                .h(px(18.0))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(relative((frac - 0.05).max(0.0)))
                        .child(pill),
                )
        };
        plot = plot.child(pill_box);
    }

    // Goal badge.
    if let (Some(g), Some(gf)) = (data.goal, goal_frac) {
        let gy = (pad_top + gf * plot_h - 16.0).max(2.0);
        plot = plot.child(
            div()
                .absolute()
                .right(px(pad_right + 2.0))
                .top(px(gy))
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(3.5))
                .bg(t.c("bg-surface").opacity(0.92))
                .font_family(mono.clone())
                .text_size(px(9.5))
                .text_color(t.c("attention-dot"))
                .child(format!("{} {}", t.tr("Goal", "目标"), data.format_val(g))),
        );
    }

    // Interactive vertical hover slices with group-hover crosshair & active dots + X labels.
    let usable_w = (width - pad_left - pad_right - x_inset * 2.0).max(120.0);
    let max_x_labels =
        ((usable_w / if narrow { 56.0 } else { 66.0 }).floor() as usize).clamp(2, 10);

    let mut overlay = div()
        .absolute()
        .left(px(pad_left + x_inset))
        .right(px(pad_right + x_inset))
        .top(px(pad_top))
        .bottom_0();

    for r in 0..n {
        let xf = x_frac(r);
        let left_f = if n <= 1 {
            0.0
        } else if r == 0 {
            0.0
        } else {
            (x_frac(r - 1) + xf) * 0.5
        };
        let right_f = if n <= 1 {
            1.0
        } else if r + 1 == n {
            1.0
        } else {
            (xf + x_frac(r + 1)) * 0.5
        };
        let slice_w = (right_f - left_f).max(0.001);
        let local_x = ((xf - left_f) / slice_w).clamp(0.0, 1.0);

        let label = data
            .row_names
            .get(r)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("—");
        let focused = focus_row == Some(r);
        let is_marked = mark_idx == Some(r);
        let show_x = x_label_visible(r, n, max_x_labels, mark_idx.or(focus_row));

        let mut tip_parts = vec![label.to_owned()];
        if let Some(mk) = &data.mark
            && mk.index == r
            && !mk.note.is_empty()
        {
            tip_parts.push(mk.note.clone());
        }
        if m == 1 {
            tip_parts.push(data.format_opt(data.series[0].values.get(r).copied().flatten()));
        } else {
            for s in &data.series {
                tip_parts.push(format!(
                    "{} {}",
                    s.name,
                    data.format_opt(s.values.get(r).copied().flatten())
                ));
            }
        }
        let tip: SharedString = tip_parts.join(" · ").into();
        let group = SharedString::from(format!("rc-ln-{id}-{r}"));

        let mut slice = div()
            .id(("rc-chart-ln", slot_key(id, 4, r)))
            .group(group.clone())
            .absolute()
            .left(relative(left_f))
            .w(relative(slice_w))
            .top_0()
            .bottom_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                // Vertical crosshair revealed on hover.
                div()
                    .absolute()
                    .left(relative(local_x))
                    .top_0()
                    .h(px(plot_h))
                    .w(px(1.0))
                    .bg(t.c("border-strong"))
                    .opacity(0.0)
                    .group_hover(group.clone(), |s| s.opacity(1.0)),
            );

        // Active point halos on hover for every finite series at this X.
        for (s_idx, s) in data.series.iter().enumerate() {
            if let Some(v) = s.values.get(r).copied().flatten() {
                let py = y_frac(v) * plot_h;
                let c = plot_series_color(s_idx, data.base_series == Some(s_idx), m, t);
                slice = slice.child(
                    div()
                        .absolute()
                        .left(relative(local_x))
                        .top(px(py - 5.0))
                        .ml(px(-5.0))
                        .size(px(10.0))
                        .rounded_full()
                        .bg(c)
                        .border_2()
                        .border_color(t.c("bg-surface"))
                        .opacity(0.0)
                        .group_hover(group.clone(), |s| s.opacity(1.0)),
                );
            }
        }

        if show_x {
            let align_shift = if n > 1 && r == 0 {
                0.0
            } else if n > 1 && r + 1 == n {
                -72.0
            } else {
                -36.0
            };
            let x_label = div()
                .absolute()
                .left(relative(local_x))
                .ml(px(align_shift))
                .bottom(px(2.0))
                .w(px(72.0))
                .h(px(16.0))
                .truncate()
                .when(n > 1 && r + 1 == n, |d| d.text_right())
                .when(n <= 1 || (r > 0 && r + 1 < n), |d| d.text_center())
                .text_size(px(10.5))
                .line_height(px(16.0))
                .font_weight(if focused || is_marked {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_marked {
                    t.c("attention-dot")
                } else if focused {
                    t.c("shell-ink")
                } else {
                    t.c("text-tertiary")
                })
                .child(label.to_owned());
            slice = slice.child(x_label);
        }

        overlay = overlay.child(slice);
    }

    plot = plot.child(overlay);
    root = root.child(plot);
    Some(root)
}

/// Render a 2D `scatter` plot with quantitative X/Y axes, optional multi-series grouping,
/// optional bubble sizing, collision-avoided point labels, negative axes, and hover tooltips.
pub(super) fn render_scatter(
    scatter: &ScatterData,
    id: usize,
    width: f32,
    mono: &SharedString,
    t: Theme,
) -> Option<Div> {
    if scatter.points.is_empty() {
        return None;
    }

    let narrow = width < 400.0;
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for pt in &scatter.points {
        x_min = x_min.min(pt.x);
        x_max = x_max.max(pt.x);
        y_min = y_min.min(pt.y);
        y_max = y_max.max(pt.y);
    }
    if let Some(g) = scatter.goal {
        y_min = y_min.min(g);
        y_max = y_max.max(g);
    }

    let x_ticks = nice_ticks(x_min, x_max, if narrow { 3 } else { 4 }, false);
    let y_ticks = nice_ticks(y_min, y_max, if narrow { 3 } else { 4 }, false);

    let tx_min = *x_ticks.first().unwrap_or(&0.0);
    let tx_max = *x_ticks.last().unwrap_or(&1.0);
    let ty_min = *y_ticks.first().unwrap_or(&0.0);
    let ty_max = *y_ticks.last().unwrap_or(&1.0);

    // Slight domain inset prevents extreme dots from kissing the border.
    let dx_pad = (tx_max - tx_min).max(1e-12) * 0.04;
    let dy_pad = (ty_max - ty_min).max(1e-12) * 0.05;
    let dom_x_min = tx_min - dx_pad;
    let dom_x_max = tx_max + dx_pad;
    let dom_y_min = ty_min - dy_pad;
    let dom_y_max = ty_max + dy_pad;
    let x_span = (dom_x_max - dom_x_min).max(1e-12);
    let y_span = (dom_y_max - dom_y_min).max(1e-12);

    let x_frac = move |v: f64| ((v - dom_x_min) / x_span).clamp(0.0, 1.0) as f32;
    let y_frac = move |v: f64| ((dom_y_max - v) / y_span).clamp(0.0, 1.0) as f32;

    let x_crosses_zero = dom_x_min < -1e-12 && dom_x_max > 1e-12;
    let y_crosses_zero = dom_y_min < -1e-12 && dom_y_max > 1e-12;

    let fmt_x_tick = |v: f64| {
        let s = format_number(v, true);
        if scatter.x_unit.trim() == "%" {
            with_unit(&s, "%")
        } else {
            s
        }
    };
    let fmt_y_tick = |v: f64| {
        let s = format_number(v, true);
        if scatter.y_unit.trim() == "%" {
            with_unit(&s, "%")
        } else {
            s
        }
    };

    let max_y_chars = y_ticks
        .iter()
        .map(|&v| fmt_y_tick(v).chars().count())
        .max()
        .unwrap_or(3);
    let pad_left = ((max_y_chars as f32) * 6.8 + 14.0).clamp(38.0, 74.0);
    let pad_right = 14.0_f32;
    let pad_top = 12.0_f32;
    let has_x_title = !scatter.x_label.is_empty();
    let pad_bottom = if has_x_title { 38.0 } else { 22.0 };
    let plot_h = if narrow { 166.0 } else { 198.0 };
    let total_h = pad_top + plot_h + pad_bottom;

    let mut root = col().w_full().min_w_0().gap(px(6.0));

    // Top row: multi-series legend and Y-axis title.
    let y_axis_title = axis_title(&scatter.y_label, &scatter.y_unit);
    let x_axis_title = axis_title(&scatter.x_label, &scatter.x_unit);
    let multi = scatter.series_names.len() > 1;

    if multi || !y_axis_title.is_empty() {
        let mut header = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .items_center()
            .gap(px(8.0))
            .flex_wrap();
        if !y_axis_title.is_empty() {
            header = header.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(y_axis_title),
            );
        }
        if multi {
            let items: Vec<(String, Hsla, bool)> = scatter
                .series_names
                .iter()
                .enumerate()
                .map(|(i, name)| (name.clone(), series_color(i, t), false))
                .collect();
            header = header.child(legend_row(&items, false, t));
        }
        root = root.child(header);
    }

    // Optional bubble size scaling.
    let size_bounds: Option<(f64, f64)> = {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for pt in &scatter.points {
            if let Some(sz) = pt.size {
                lo = lo.min(sz);
                hi = hi.max(sz);
            }
        }
        (lo.is_finite() && hi.is_finite() && hi > 0.0).then_some((lo, hi))
    };

    let point_radius = |sz: Option<f64>, focused: bool| -> f32 {
        let base = if let (Some(v), Some((lo, hi))) = (sz, size_bounds) {
            if (hi - lo).abs() < 1e-12 {
                6.0
            } else {
                let norm = ((v - lo) / (hi - lo)).clamp(0.0, 1.0).sqrt() as f32;
                4.2 + norm * 6.0
            }
        } else {
            4.8
        };
        if focused { base + 1.5 } else { base }
    };

    let paint_pts: Vec<(f32, f32, f32, Hsla, bool)> = scatter
        .points
        .iter()
        .map(|pt| {
            let focused = scatter.focus_row == Some(pt.row_idx);
            let dimmed = scatter.focus_row.is_some() && !focused;
            let mut color = series_color(pt.series_idx, t);
            if dimmed {
                color = color.opacity(0.36);
            }
            (
                x_frac(pt.x),
                y_frac(pt.y),
                point_radius(pt.size, focused),
                color,
                focused,
            )
        })
        .collect();

    let x_grid: Vec<(f32, bool)> = x_ticks
        .iter()
        .map(|&v| (x_frac(v), v.abs() < 1e-9))
        .collect();
    let y_grid: Vec<(f32, bool)> = y_ticks
        .iter()
        .map(|&v| (y_frac(v), v.abs() < 1e-9))
        .collect();
    let x_zero_f = x_crosses_zero.then(|| x_frac(0.0));
    let y_zero_f = y_crosses_zero.then(|| y_frac(0.0));
    let goal_frac = scatter
        .goal
        .filter(|&g| g >= dom_y_min && g <= dom_y_max)
        .map(y_frac);

    let grid_subtle = t.c("border-subtle");
    let grid_strong = t.c("border-strong");
    let frame_border = t.c("border-default");
    let accent_mark = t.c("attention-dot");

    let canvas_layer = div()
        .absolute()
        .left(px(pad_left))
        .right(px(pad_right))
        .top(px(pad_top))
        .h(px(plot_h))
        .rounded(px(4.0))
        .border_1()
        .border_color(frame_border)
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let ox = px_val(bounds.origin.x);
                    let oy = px_val(bounds.origin.y);
                    let w = px_val(bounds.size.width);
                    let h = px_val(bounds.size.height);
                    if w <= 4.0 || h <= 4.0 {
                        return;
                    }

                    for &(yf, _) in &y_grid {
                        let y = oy + yf * h;
                        let rect = Bounds::new(point(px(ox), px(y)), size(px(w), px(1.0)));
                        window.paint_quad(fill(rect, grid_subtle));
                    }
                    for &(xf, _) in &x_grid {
                        let x = ox + xf * w;
                        let rect = Bounds::new(point(px(x), px(oy)), size(px(1.0), px(h)));
                        window.paint_quad(fill(rect, grid_subtle));
                    }

                    if let Some(yz) = y_zero_f {
                        let y = oy + yz * h;
                        let rect = Bounds::new(point(px(ox), px(y)), size(px(w), px(1.2)));
                        window.paint_quad(fill(rect, grid_strong));
                    }
                    if let Some(xz) = x_zero_f {
                        let x = ox + xz * w;
                        let rect = Bounds::new(point(px(x), px(oy)), size(px(1.2), px(h)));
                        window.paint_quad(fill(rect, grid_strong));
                    }

                    if let Some(gf) = goal_frac {
                        let gy = oy + gf * h;
                        let mut pb = PathBuilder::stroke(px(1.3)).dash_array(&[px(4.0), px(3.0)]);
                        pb.move_to(point(px(ox), px(gy)));
                        pb.line_to(point(px(ox + w), px(gy)));
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, accent_mark);
                        }
                    }

                    for &(xf, yf, r, color, focused) in &paint_pts {
                        let cx_p = ox + xf * w;
                        let cy_p = oy + yf * h;
                        if focused {
                            let halo_r = r + 4.5;
                            let halo = Bounds::new(
                                point(px(cx_p - halo_r), px(cy_p - halo_r)),
                                size(px(halo_r * 2.0), px(halo_r * 2.0)),
                            );
                            window.paint_quad(
                                fill(halo, color.opacity(0.18)).corner_radii(px(halo_r)),
                            );
                        }
                        let rect = Bounds::new(
                            point(px(cx_p - r), px(cy_p - r)),
                            size(px(r * 2.0), px(r * 2.0)),
                        );
                        window.paint_quad(quad(
                            rect,
                            px(r),
                            color.opacity(if focused { 0.92 } else { 0.72 }),
                            px(1.4),
                            color,
                            Default::default(),
                        ));
                    }
                },
            )
            .size_full(),
        );

    let mut plot = div().relative().w_full().h(px(total_h)).child(canvas_layer);

    // Y-axis ticks.
    for &tick in &y_ticks {
        let y = pad_top + y_frac(tick) * plot_h;
        plot = plot.child(
            div()
                .absolute()
                .left_0()
                .w(px(pad_left - 8.0))
                .top(px(y - 7.0))
                .text_right()
                .whitespace_nowrap()
                .font_family(mono.clone())
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(t.c("text-tertiary"))
                .child(fmt_y_tick(tick)),
        );
    }

    // X-axis ticks.
    let mut x_axis_bar = div()
        .absolute()
        .left(px(pad_left))
        .right(px(pad_right))
        .top(px(pad_top + plot_h + 4.0))
        .h(px(16.0));
    for &tick in &x_ticks {
        let xf = x_frac(tick);
        x_axis_bar = x_axis_bar.child(
            div()
                .absolute()
                .left(relative(xf))
                .ml(px(-28.0))
                .w(px(56.0))
                .text_center()
                .whitespace_nowrap()
                .font_family(mono.clone())
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(fmt_x_tick(tick)),
        );
    }
    plot = plot.child(x_axis_bar);

    if !x_axis_title.is_empty() {
        plot = plot.child(
            div()
                .absolute()
                .left(px(pad_left))
                .right(px(pad_right))
                .bottom(px(0.0))
                .text_center()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(x_axis_title),
        );
    }

    // Collision-avoided inline point labels + interactive hover hit targets.
    let est_plot_w = (width - pad_left - pad_right).max(120.0);
    let show_inline_labels = scatter.points.len() <= 10;
    let mut placed_boxes: Vec<(f32, f32, f32, f32)> = Vec::new();

    let mut hit_layer = div()
        .absolute()
        .left(px(pad_left))
        .right(px(pad_right))
        .top(px(pad_top))
        .h(px(plot_h));

    for (idx, pt) in scatter.points.iter().enumerate() {
        let xf = x_frac(pt.x);
        let yf = y_frac(pt.y);
        let focused = scatter.focus_row == Some(pt.row_idx);
        let color = series_color(pt.series_idx, t);

        let x_text = with_unit(&format_number(pt.x, false), &scatter.x_unit);
        let y_text = with_unit(&format_number(pt.y, false), &scatter.y_unit);
        let mut tip_parts = Vec::new();
        if !pt.label.is_empty() {
            tip_parts.push(pt.label.clone());
        }
        if multi && let Some(sname) = scatter.series_names.get(pt.series_idx) {
            tip_parts.push(sname.clone());
        }
        let x_prefix = if scatter.x_label.is_empty() {
            "X"
        } else {
            &scatter.x_label
        };
        let y_prefix = if scatter.y_label.is_empty() {
            "Y"
        } else {
            &scatter.y_label
        };
        tip_parts.push(format!("{x_prefix} {x_text}"));
        tip_parts.push(format!("{y_prefix} {y_text}"));
        if let Some(sz) = pt.size {
            let sz_name = scatter
                .size_label
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| t.tr("Size", "大小"));
            tip_parts.push(format!("{sz_name} {}", format_number(sz, false)));
        }
        let tip: SharedString = tip_parts.join(" · ").into();

        // Inline label when sparse or focused, skipping overlapping rectangles.
        if (show_inline_labels || focused) && !pt.label.is_empty() {
            let est_x = xf * est_plot_w;
            let est_y = yf * plot_h;
            let est_w = ((pt.label.chars().count().min(12) as f32) * 6.5 + 8.0).clamp(24.0, 86.0);
            let est_h = 14.0_f32;
            let place_left = xf > 0.72;
            let lx = if place_left {
                est_x - est_w - 8.0
            } else {
                est_x + 8.0
            };
            let ly = (est_y - 7.0).clamp(2.0, (plot_h - est_h - 2.0).max(2.0));
            let overlaps = placed_boxes.iter().any(|&(ax, ay, aw, ah)| {
                lx < ax + aw + 2.0
                    && lx + est_w + 2.0 > ax
                    && ly < ay + ah + 2.0
                    && ly + est_h + 2.0 > ay
            });
            if !overlaps || focused {
                placed_boxes.push((lx, ly, est_w, est_h));
                let offset_x = if place_left { -(est_w + 8.0) } else { 8.0 };
                hit_layer = hit_layer.child(
                    div()
                        .absolute()
                        .left(relative(xf))
                        .ml(px(offset_x))
                        .top(px(ly))
                        .max_w(px(86.0))
                        .truncate()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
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
                        .child(pt.label.clone()),
                );
            }
        }

        // Interactive hover hit target centered on the point.
        let hit_r = 9.0_f32;
        hit_layer = hit_layer.child(
            div()
                .id(("rc-chart-sc", slot_key(id, 5, idx)))
                .absolute()
                .left(relative(xf))
                .top(relative(yf))
                .ml(px(-hit_r))
                .mt(px(-hit_r))
                .size(px(hit_r * 2.0))
                .rounded_full()
                .hover(move |s| s.border_2().border_color(color).bg(color.opacity(0.16)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
        );
    }

    plot = plot.child(hit_layer);
    root = root.child(plot);
    Some(root)
}

fn axis_title(label: &str, unit: &str) -> String {
    match (label.trim(), unit.trim()) {
        ("", "") => String::new(),
        ("", u) => u.to_owned(),
        (l, "") => l.to_owned(),
        (l, u) => format!("{l} ({u})"),
    }
}
