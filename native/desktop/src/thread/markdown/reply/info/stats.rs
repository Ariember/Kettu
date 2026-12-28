//! `ui stats` card: two to four headline figures in responsive tiles with
//! synchronized figure scaling, semantic change highlights, and monotone cubic
//! sparkline trends painted directly onto a GPUI canvas.

use gpui::{
    Context, Div, FontWeight, Hsla, InteractiveElement as _, LineCap, LineJoin, ParentElement as _,
    PathBuilder, PathStyle, SharedString, StatefulInteractiveElement as _, StrokeOptions,
    Styled as _, canvas, div, point, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    ui::{Theme, col, row, text_medium},
};

use super::common::{NUM_FONT, card_text, estimate_width, is_currency, wait_bar};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChangeTone {
    Ok,
    Bad,
    Neutral,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SplitValue {
    pub(super) before: String,
    pub(super) figure: String,
    pub(super) after: String,
}

pub(super) fn change_tone(change: &str) -> ChangeTone {
    let lower = change.to_ascii_lowercase();
    let is_better = [
        "好",
        "快",
        "少了",
        "改善",
        "达标",
        "省",
        "提升",
        "better",
        "faster",
        "improved",
        "fewer",
        "saved",
        "on target",
        "mejor",
        "besser",
        "mieux",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if is_better {
        return ChangeTone::Ok;
    }
    let is_worse = [
        "差",
        "慢",
        "超",
        "变坏",
        "恶化",
        "worse",
        "slower",
        "missed",
        "regress",
        "peor",
        "schlechter",
        "pire",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
        || has_word(&lower, "over");
    if is_worse {
        return ChangeTone::Bad;
    }
    ChangeTone::Neutral
}

fn has_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == word)
}

pub(super) fn split_value(value: &str) -> SplitValue {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return SplitValue {
            before: String::new(),
            figure: String::new(),
            after: String::new(),
        };
    }
    let mut num_start = None;
    let mut iter = trimmed.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if ch.is_ascii_digit() {
            num_start = Some(idx);
            break;
        }
        if matches!(ch, '-' | '−')
            && iter
                .peek()
                .is_some_and(|&(_, next)| next.is_ascii_digit() || next == '.')
        {
            num_start = Some(idx);
            break;
        }
    }
    let Some(start) = num_start else {
        return SplitValue {
            before: String::new(),
            figure: trimmed.to_owned(),
            after: String::new(),
        };
    };
    let mut end = start;
    for (rel, ch) in trimmed[start..].char_indices() {
        if rel == 0 && matches!(ch, '-' | '−') {
            end = start + ch.len_utf8();
        } else if ch.is_ascii_digit() || matches!(ch, '.' | ',') {
            end = start + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    SplitValue {
        before: trimmed[..start].to_owned(),
        figure: trimmed[start..end].to_owned(),
        after: trimmed[end..].trim_start().to_owned(),
    }
}

pub(super) fn trend_of(cell: &str) -> Vec<f32> {
    let values: Vec<f32> = cell
        .split(|c: char| c == ',' || c == '，' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .collect();
    if values.len() >= 3 {
        values
    } else {
        Vec::new()
    }
}

/// Computes monotone cubic tangents (Fritsch-Carlson) so sparklines stay smooth without overshoot.
pub(super) fn monotone_tangents(pts: &[(f32, f32)]) -> Vec<f32> {
    let n = pts.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let mut dx = Vec::with_capacity(n - 1);
    let mut slope = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        let d = (pts[i + 1].0 - pts[i].0).max(1e-4);
        dx.push(d);
        slope.push((pts[i + 1].1 - pts[i].1) / d);
    }
    let mut tangents = vec![0.0; n];
    tangents[0] = slope[0];
    tangents[n - 1] = slope[n - 2];
    for i in 1..n - 1 {
        let before = slope[i - 1];
        let after = slope[i];
        if before * after <= 0.0 {
            tangents[i] = 0.0;
        } else {
            let a = dx[i - 1];
            let b = dx[i];
            tangents[i] = (3.0 * (a + b)) / ((2.0 * b + a) / before + (b + 2.0 * a) / after);
        }
    }
    tangents
}

pub(super) fn grid_columns(count: usize, width: f32) -> usize {
    if count <= 1 {
        return 1;
    }
    if width < 270.0 {
        return 1;
    }
    let narrow = width < 460.0;
    if narrow {
        if count >= 4 {
            2
        } else if count == 3 && width < 340.0 {
            1
        } else {
            count
        }
    } else {
        count.min(4)
    }
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    _cx: &mut Context<Workbench>,
) -> Div {
    let waiting = if card.done {
        0
    } else {
        3usize.saturating_sub(card.rows.len())
    };
    let count = (card.rows.len() + waiting).max(1);
    let cols = grid_columns(count, width);
    let narrow = width < 460.0;
    let compact = narrow && cols >= 3;
    let gap = if compact { 8.0 } else { 10.0 };
    let pad_x = if compact { 12.0 } else { 15.0 };
    let tile_inner =
        ((width - gap * (cols.saturating_sub(1) as f32)) / cols as f32 - pad_x * 2.0).max(64.0);

    let scale = t.ui_scale();
    let base_fig = (if compact { 21.0 } else { 26.0 }) * scale;
    let base_unit = (if compact { 12.0 } else { 13.5 }) * scale;
    let widest = card
        .rows
        .iter()
        .map(|row| {
            let split = split_value(row.get(1).map_or("", String::as_str));
            let gaps = if split.before.is_empty() { 0.0 } else { 3.0 }
                + if split.after.is_empty() { 0.0 } else { 3.0 };
            (if split.before.is_empty() {
                0.0
            } else {
                estimate_width(&split.before, base_unit, false)
            }) + estimate_width(&split.figure, base_fig, true)
                + (if split.after.is_empty() {
                    0.0
                } else {
                    estimate_width(&split.after, base_unit, false)
                })
                + gaps
        })
        .fold(0.0_f32, f32::max);

    let ratio = if widest > tile_inner && widest > 0.0 {
        (tile_inner / widest).clamp(15.5 * scale / base_fig, 1.0)
    } else {
        1.0
    };
    let fig_px = (base_fig * ratio * 10.0).round() / 10.0;
    let unit_px = ((base_unit * ratio * 10.0).round() / 10.0).max(11.0 * scale);
    let tall = !card.done
        || card
            .rows
            .iter()
            .any(|r| !trend_of(r.get(3).map_or("", String::as_str)).is_empty());

    let mut grid = div()
        .grid()
        .grid_cols(cols as u16)
        .w_full()
        .min_w_0()
        .gap(px(gap));

    for (ix, row_data) in card.rows.iter().enumerate() {
        let name = row_data.first().map_or("", String::as_str);
        let value = row_data.get(1).map_or("", String::as_str);
        let change = row_data.get(2).map_or("", String::as_str);
        let trend = trend_of(row_data.get(3).map_or("", String::as_str));
        grid = grid.child(render_tile(
            id, ix, name, value, change, trend, fig_px, unit_px, pad_x, tall, t,
        ));
    }

    for i in 0..waiting {
        let key = ((id as u64) << 8) | (i as u64);
        grid = grid.child(
            col()
                .min_w_0()
                .px(px(pad_x))
                .py(px(13.0))
                .gap(px(8.0))
                .rounded(px(10.0))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(wait_bar(("rc-stat-w1", key), Some(56.0), 11.0, t))
                .child(wait_bar(("rc-stat-w2", key), Some(92.0), 22.0, t))
                .child(wait_bar(("rc-stat-w3", key), Some(48.0), 11.0, t)),
        );
    }

    div().w_full().min_w_0().child(grid)
}

#[allow(clippy::too_many_arguments)]
fn render_tile(
    card_id: usize,
    ix: usize,
    name: &str,
    value: &str,
    change: &str,
    trend: Vec<f32>,
    fig_px: f32,
    unit_px: f32,
    pad_x: f32,
    tall: bool,
    t: Theme,
) -> Div {
    let split = split_value(value);
    let tone = change_tone(change);
    let change_color = match tone {
        ChangeTone::Ok => t.c("success"),
        ChangeTone::Bad => t.c("danger"),
        ChangeTone::Neutral => t.c("text-secondary"),
    };
    let trend_color = match tone {
        ChangeTone::Ok => t.c("success"),
        ChangeTone::Bad => t.c("danger"),
        ChangeTone::Neutral => t.c("series-1"),
    };
    let loud = tone != ChangeTone::Neutral;
    let tip = tile_tooltip(name, value, change, &trend, t);
    let tile_id = ("rc-stat-tile", ((card_id as u64) << 12) | (ix as u64));

    let mut value_row = row().min_w_0().flex_wrap().items_baseline().gap(px(3.0));
    if !split.before.is_empty() {
        let currency = is_currency(&split.before);
        value_row = value_row.child(
            div()
                .text_size(px(unit_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if currency {
                    t.c("text-secondary")
                } else {
                    t.c("text-primary")
                })
                .child(split.before),
        );
    }
    value_row = value_row.child(
        div()
            .font_family(NUM_FONT)
            .text_size(px(fig_px))
            .line_height(px(fig_px * 1.12))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("shell-strong"))
            .child(split.figure),
    );
    if !split.after.is_empty() {
        value_row = value_row.child(
            div()
                .text_size(px(unit_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .child(split.after),
        );
    }

    let change_el = if change.is_empty() {
        div()
            .h(px(17.0 * t.ui_scale()))
            .text_size(px(12.0 * t.ui_scale()))
            .child("\u{00a0}")
    } else if loud {
        let pill_bg = match tone {
            ChangeTone::Ok => t.c("success-tint"),
            ChangeTone::Bad => t.c("danger-tint"),
            ChangeTone::Neutral => t.c("bg-subtle"),
        };
        div()
            .px(px(6.5))
            .py(px(1.5))
            .rounded(px(999.0))
            .bg(pill_bg)
            .text_size(px(11.5 * t.ui_scale()))
            .line_height(px(15.0 * t.ui_scale()))
            .text_color(change_color)
            .child(card_text(change, Some(text_medium(change)), t))
    } else {
        div()
            .text_size(px(12.0 * t.ui_scale()))
            .line_height(px(16.0 * t.ui_scale()))
            .text_color(change_color)
            .child(card_text(change, None, t))
    };

    let tile = col()
        .id(tile_id)
        .min_w_0()
        .overflow_hidden()
        .justify_between()
        .rounded(px(10.0))
        .bg(t.c("shell-card"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .hover(|s| s.border_color(t.c("border-default")))
        .when(tall, |el| el.min_h(px(108.0)))
        .when_some(tip, |el, text| {
            el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        })
        .child(
            col()
                .min_w_0()
                .px(px(pad_x))
                .pt(px(12.0))
                .pb(px(if trend.is_empty() { 12.0 } else { 6.0 }))
                .gap(px(5.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0 * t.ui_scale()))
                        .line_height(px(16.0 * t.ui_scale()))
                        .font_weight(text_medium(name))
                        .text_color(t.c("text-secondary"))
                        .child(name.to_owned()),
                )
                .child(value_row)
                .child(row().min_w_0().child(change_el)),
        )
        .when(!trend.is_empty(), |el| {
            el.child(render_sparkline(trend, trend_color, loud, t))
        });

    div().min_w_0().child(tile)
}

fn tile_tooltip(
    name: &str,
    value: &str,
    change: &str,
    trend: &[f32],
    t: Theme,
) -> Option<SharedString> {
    if name.is_empty() && value.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if !name.is_empty() && !value.is_empty() {
        parts.push(format!("{name}: {value}"));
    } else if !value.is_empty() {
        parts.push(value.to_owned());
    } else {
        parts.push(name.to_owned());
    }
    if !change.is_empty() {
        parts.push(change.to_owned());
    }
    if trend.len() >= 3 {
        let low = trend.iter().copied().fold(f32::INFINITY, f32::min);
        let high = trend.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let summary = if t.zh {
            format!(
                "趋势 {} 点（{} ~ {}）",
                trend.len(),
                compact_num(low),
                compact_num(high)
            )
        } else {
            format!(
                "Trend ({} pts, {}–{})",
                trend.len(),
                compact_num(low),
                compact_num(high)
            )
        };
        parts.push(summary);
    }
    Some(SharedString::from(parts.join(" · ")))
}

fn compact_num(v: f32) -> String {
    if (v - v.round()).abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn render_sparkline(values: Vec<f32>, accent: Hsla, loud: bool, t: Theme) -> Div {
    let stroke_color = if loud {
        accent
    } else {
        accent.opacity(if t.dark { 0.85 } else { 0.78 })
    };
    let wash_color = accent.opacity(if loud {
        if t.dark { 0.18 } else { 0.13 }
    } else if t.dark {
        0.12
    } else {
        0.09
    });

    div().w_full().h(px(34.0)).overflow_hidden().child(
        canvas(
            move |_, _, _| (),
            move |bounds, _, window, _| {
                let ox = bounds.origin.x / px(1.0);
                let oy = bounds.origin.y / px(1.0);
                let w = bounds.size.width / px(1.0);
                let h = bounds.size.height / px(1.0);
                if values.len() < 3 || w <= 4.0 || h <= 6.0 {
                    return;
                }
                let low = values.iter().copied().fold(f32::INFINITY, f32::min);
                let high = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let span = high - low;
                let flat = span < high.abs() * 0.2;
                let pad_x = 3.0_f32;
                let usable_w = (w - pad_x * 2.0).max(2.0);
                let denom = (values.len() - 1) as f32;
                let pts: Vec<(f32, f32)> = values
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| {
                        let x = ox + pad_x + (i as f32 / denom) * usable_w;
                        let y_norm = if flat {
                            let scale = if high.abs() > 1e-6 { high.abs() } else { 1.0 };
                            0.5 - ((v - low) / scale) * 0.45
                        } else {
                            0.84 - ((v - low) / span) * 0.68
                        };
                        let y = oy + (y_norm.clamp(0.10, 0.88) * h);
                        (x, y)
                    })
                    .collect();

                let tangents = monotone_tangents(&pts);

                // Translucent area wash underneath the sparkline curve.
                let mut fill = PathBuilder::fill();
                fill.move_to(point(px(pts[0].0), px(oy + h)));
                fill.line_to(point(px(pts[0].0), px(pts[0].1)));
                for i in 0..pts.len() - 1 {
                    let (x0, y0) = pts[i];
                    let (x1, y1) = pts[i + 1];
                    let third = (x1 - x0) / 3.0;
                    fill.cubic_bezier_to(
                        point(px(x1), px(y1)),
                        point(px(x0 + third), px(y0 + tangents[i] * third)),
                        point(px(x1 - third), px(y1 - tangents[i + 1] * third)),
                    );
                }
                if let Some(&(last_x, _)) = pts.last() {
                    fill.line_to(point(px(last_x), px(oy + h)));
                }
                fill.close();
                if let Ok(path) = fill.build() {
                    window.paint_path(path, wash_color);
                }

                // Crisp monotone cubic stroke.
                let mut line =
                    PathBuilder::stroke(px(1.75)).with_style(PathStyle::Stroke(StrokeOptions {
                        line_width: 1.75,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        miter_limit: 4.0,
                    }));
                line.move_to(point(px(pts[0].0), px(pts[0].1)));
                for i in 0..pts.len() - 1 {
                    let (x0, y0) = pts[i];
                    let (x1, y1) = pts[i + 1];
                    let third = (x1 - x0) / 3.0;
                    line.cubic_bezier_to(
                        point(px(x1), px(y1)),
                        point(px(x0 + third), px(y0 + tangents[i] * third)),
                        point(px(x1 - third), px(y1 - tangents[i + 1] * third)),
                    );
                }
                if let Ok(path) = line.build() {
                    window.paint_path(path, stroke_color);
                }

                // Endpoint dot marking the latest value.
                if let Some(&(lx, ly)) = pts.last() {
                    let r = px(2.5);
                    let dot_bounds = gpui::Bounds::new(
                        point(px(lx) - r, px(ly) - r),
                        gpui::size(px(5.0), px(5.0)),
                    );
                    window.paint_quad(gpui::fill(dot_bounds, stroke_color).corner_radii(r));
                }
            },
        )
        .size_full(),
    )
}
