mod bars;
mod data;
mod plots;

use gpui::{Context, Div, Hsla, ParentElement as _, SharedString, Styled as _, div, px};

use crate::{
    Workbench,
    pages::kit::mix,
    reply_cards::ReplyCard,
    ui::{Theme, col, row},
};

use self::data::{ChartData, ChartKind, ScatterData};

/// Render the body of a `ui chart` reply card for all seven chart kinds:
/// `bar`, `column`, `line`, `area`, `stacked`, `share` (`pie`/`donut`), and `scatter`.
/// Returns `None` when the table cannot be charted so the caller falls back to a table.
pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let kind = ChartKind::from_card(card);
    if !card.done && card.rows.is_empty() {
        return Some(render_wait_skeleton(t));
    }
    if card.rows.is_empty() {
        return None;
    }

    let safe_w = if width.is_finite() && width > 0.0 {
        width.max(120.0)
    } else {
        480.0
    };
    let mono = cx
        .try_global::<gpui_component::Theme>()
        .map(|theme| theme.mono_font_family.clone())
        .unwrap_or_else(|| SharedString::from("JetBrains Mono"));

    match kind {
        ChartKind::Scatter => {
            let scatter = ScatterData::extract(card)?;
            plots::render_scatter(&scatter, id, safe_w, &mono, t)
        }
        ChartKind::Share => {
            let data = ChartData::extract(card, kind);
            bars::render_share(card, &data, id, safe_w, &mono, t)
        }
        ChartKind::Bar => {
            let data = ChartData::extract(card, kind);
            bars::render_bars(card, &data, id, safe_w, &mono, t)
        }
        ChartKind::Column => {
            let data = ChartData::extract(card, kind);
            plots::render_columns(&data, false, id, safe_w, &mono, t)
        }
        ChartKind::Stacked => {
            let data = ChartData::extract(card, kind);
            plots::render_columns(&data, true, id, safe_w, &mono, t)
        }
        ChartKind::Line => {
            let data = ChartData::extract(card, kind);
            plots::render_lines(&data, false, id, safe_w, &mono, t)
        }
        ChartKind::Area => {
            let data = ChartData::extract(card, kind);
            plots::render_lines(&data, true, id, safe_w, &mono, t)
        }
    }
}

pub(super) fn slot_key(id: usize, section: u64, index: usize) -> u64 {
    ((id as u64) << 24) ^ (section << 18) ^ (index as u64)
}

pub(super) fn series_color(index: usize, t: Theme) -> Hsla {
    let base = match index % 6 {
        0 => t.c("series-1"),
        1 => t.c("series-2"),
        2 => t.c("series-3"),
        3 => t.c("series-4"),
        4 => t.c("series-5"),
        _ => t.c("series-6"),
    };
    if index < 6 {
        base
    } else {
        let blend = if t.dark {
            t.c("bg-app")
        } else {
            t.c("fill-ink")
        };
        mix(base, blend, 0.24)
    }
}

pub(super) fn legend_row(items: &[(String, Hsla, bool)], line_glyph: bool, t: Theme) -> Div {
    let mut wrap = row().min_w_0().flex_wrap().gap_x(px(12.0)).gap_y(px(4.0));
    for (label, color, dashed) in items {
        let glyph = if line_glyph {
            if *dashed {
                row()
                    .flex_none()
                    .gap(px(2.0))
                    .child(div().w(px(5.0)).h(px(2.0)).rounded_full().bg(*color))
                    .child(div().w(px(5.0)).h(px(2.0)).rounded_full().bg(*color))
            } else {
                row()
                    .flex_none()
                    .items_center()
                    .child(div().w(px(12.0)).h(px(2.0)).rounded_full().bg(*color))
            }
        } else {
            div().flex_none().size(px(8.0)).rounded(px(2.5)).bg(*color)
        };
        wrap = wrap.child(
            row()
                .flex_none()
                .gap(px(5.0))
                .items_center()
                .child(glyph)
                .child(
                    div()
                        .max_w(px(160.0))
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(label.clone()),
                ),
        );
    }
    wrap
}

fn render_wait_skeleton(t: Theme) -> Div {
    let bar = |frac: f32| {
        row()
            .w_full()
            .gap(px(10.0))
            .items_center()
            .child(
                div()
                    .w(px(68.0))
                    .h(px(10.0))
                    .rounded(px(4.0))
                    .bg(t.c("bg-subtle")),
            )
            .child(
                div()
                    .flex_1()
                    .h(px(10.0))
                    .rounded(px(4.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(frac))
                            .rounded(px(4.0))
                            .bg(t.c("border-subtle")),
                    ),
            )
    };
    col()
        .w_full()
        .gap(px(8.0))
        .py(px(4.0))
        .child(bar(0.76))
        .child(bar(0.52))
        .child(bar(0.34))
}

#[cfg(test)]
mod tests {
    use super::bars::share_valid;
    use super::data::{
        ChangeTone, ChartData, ChartKind, ScatterData, change_of, finite_runs, format_number,
        monotone_cubic_segments, nice_ticks, parse_cell_number, with_unit, x_label_visible,
    };
    use crate::reply_cards::parse;

    #[test]
    fn parses_signed_currency_units_magnitudes_and_rejects_abnormal_cells() {
        let p = parse_cell_number("1,900 ms").unwrap();
        assert_eq!(p.value, 1900.0);
        assert_eq!(p.unit, "ms");

        let neg = parse_cell_number("\u{2212}$42.5").unwrap();
        assert_eq!(neg.value, -42.5);
        assert_eq!(neg.unit, "$");

        let cur_neg = parse_cell_number("$-12.25").unwrap();
        assert_eq!(cur_neg.value, -12.25);
        assert_eq!(cur_neg.unit, "$");

        let pct = parse_cell_number("**+18.5%**").unwrap();
        assert_eq!(pct.value, 18.5);
        assert_eq!(pct.unit, "%");

        let scaled = parse_cell_number("1.5K").unwrap();
        assert_eq!(scaled.value, 1500.0);
        assert_eq!(scaled.unit, "");

        let bytes = parse_cell_number("12 B").unwrap();
        assert_eq!(bytes.value, 12.0);
        assert_eq!(bytes.unit, "B");

        let billion = parse_cell_number("1.2B").unwrap();
        assert_eq!(billion.value, 1_200_000_000.0);

        let zh = parse_cell_number("¥3.5万").unwrap();
        assert_eq!(zh.value, 35_000.0);
        assert_eq!(zh.unit, "¥");

        let sci = parse_cell_number("2.5e-3").unwrap();
        assert!((sci.value - 0.0025).abs() < 1e-12);

        for bad in [
            "",
            "—",
            "-",
            "N/A",
            "null",
            "NaN",
            "Infinity",
            "2026-04-12",
            "09:30",
            "1.2.3",
            "3/5",
            "10..50",
            "10-20",
            "not a number",
        ] {
            assert!(
                parse_cell_number(bad).is_none(),
                "expected None for abnormal cell {bad:?}"
            );
        }
    }

    #[test]
    fn formats_numbers_with_units_and_change_tones() {
        assert_eq!(
            with_unit(&format_number(-120.5, false), "$"),
            "\u{2212}$120.5"
        );
        assert_eq!(with_unit(&format_number(1900.0, false), "ms"), "1,900 ms");
        assert_eq!(with_unit(&format_number(42.0, false), "%"), "42%");
        assert_eq!(with_unit(&format_number(12.0, false), "次"), "12次");
        assert_eq!(format_number(1_500_000.0, false), "1.5M");
        assert_eq!(format_number(-0.0, false), "0");

        let faster = change_of(1900.0, 180.0, "ms").unwrap();
        assert_eq!(faster.text, "\u{2212}91%");
        assert_eq!(faster.tone, ChangeTone::Ok);

        let slower = change_of(100.0, 140.0, "ms").unwrap();
        assert_eq!(slower.text, "+40%");
        assert_eq!(slower.tone, ChangeTone::Warn);

        let neutral = change_of(100.0, 140.0, "users").unwrap();
        assert_eq!(neutral.tone, ChangeTone::Neutral);
        assert!(change_of(0.0, 10.0, "ms").is_none());
    }

    #[test]
    fn extracts_multi_series_base_focus_mark_and_gaps() {
        let src = "\
title: Search is ten times faster
kind: line
unit: ms
base: Before
| Step | Before | After |
|---|---|---|
| Cold | 1900 | 180 |
| Warm (Cache enabled) | 800 | — |
| Hot | 600 | -20 |
";
        let card = parse("chart", src, true);
        let data = ChartData::extract(&card, ChartKind::from_card(&card));
        assert_eq!(data.series.len(), 2);
        assert_eq!(data.base_series, Some(0));
        assert_eq!(data.unit, "ms");
        let mk = data.mark.expect("inline parenthetical mark extracted");
        assert_eq!(mk.index, 1);
        assert_eq!(mk.label, "Warm");
        assert_eq!(mk.note, "Cache enabled");

        let runs = finite_runs(&data.series[1].values);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0], vec![(0, 180.0)]);
        assert_eq!(runs[1], vec![(2, -20.0)]);
    }

    #[test]
    fn nice_ticks_handles_zero_negative_and_degenerate_ranges() {
        let pos = nice_ticks(0.0, 95.0, 4, true);
        assert_eq!(*pos.first().unwrap(), 0.0);
        assert!(*pos.last().unwrap() >= 95.0);

        let mixed = nice_ticks(-35.0, 65.0, 4, true);
        assert!(*mixed.first().unwrap() <= -35.0);
        assert!(*mixed.last().unwrap() >= 65.0);
        assert!(mixed.iter().any(|v| v.abs() < 1e-9));

        let all_zero = nice_ticks(0.0, 0.0, 4, true);
        assert!(all_zero.len() >= 2);
        assert!(*all_zero.last().unwrap() > 0.0);

        let constant = nice_ticks(42.0, 42.0, 4, false);
        assert!(*constant.first().unwrap() < 42.0);
        assert!(*constant.last().unwrap() > 42.0);

        let nan_safe = nice_ticks(f64::NAN, f64::INFINITY, 4, true);
        assert!(nan_safe.len() >= 2);
    }

    #[test]
    fn monotone_spline_stays_finite_and_monotonic() {
        let pts = [(0.0, 100.0), (50.0, 40.0), (100.0, 40.0), (150.0, 10.0)];
        let segs = monotone_cubic_segments(&pts);
        assert_eq!(segs.len(), 3);
        for seg in &segs {
            assert!(seg.c1.0.is_finite() && seg.c1.1.is_finite());
            assert!(seg.c2.0.is_finite() && seg.c2.1.is_finite());
        }
        // Flat segment stays flat without ringing.
        assert!((segs[1].c1.1 - 40.0).abs() < 1e-4);
        assert!((segs[1].c2.1 - 40.0).abs() < 1e-4);

        assert!(monotone_cubic_segments(&[(10.0, 20.0)]).is_empty());
    }

    #[test]
    fn scatter_supports_labeled_grouped_bubble_and_numeric_x_tables() {
        let labeled = parse(
            "scatter",
            "| Model | Latency (ms) | Score (%) | Tier | Params |\n\
             |---|---|---|---|---|\n\
             | Alpha | 120 | 88 | Fast | 7 |\n\
             | Beta | -10 | 95 | Pro | 70 |\n\
             | Broken | N/A | 50 | Fast | 3 |",
            true,
        );
        let sc = ScatterData::extract(&labeled).expect("labeled scatter");
        assert_eq!(sc.points.len(), 2);
        assert_eq!(sc.x_unit, "ms");
        assert_eq!(sc.y_unit, "%");
        assert_eq!(sc.series_names, vec!["Fast", "Pro"]);
        assert_eq!(sc.points[0].size, Some(7.0));
        assert_eq!(sc.points[1].x, -10.0);

        let numeric_x = parse(
            "scatter",
            "| X | Series A | Series B |\n\
             |---|---|---|\n\
             | -2 | 4 | -1 |\n\
             | 0 | 0 | 2 |\n\
             | 3 | 9 | 5 |",
            true,
        );
        let sc2 = ScatterData::extract(&numeric_x).expect("numeric-x scatter");
        assert_eq!(sc2.series_names, vec!["Series A", "Series B"]);
        assert_eq!(sc2.points.len(), 6);

        let invalid = parse("scatter", "| Name | Note |\n|---|---|\n| A | text |", true);
        assert!(ScatterData::extract(&invalid).is_none());
    }

    #[test]
    fn kind_aliases_and_x_label_thinning_work() {
        assert_eq!(
            ChartKind::from_card(&parse("pie", "", true)),
            ChartKind::Share
        );
        assert_eq!(
            ChartKind::from_card(&parse("chart", "kind: donut", true)),
            ChartKind::Share
        );
        assert_eq!(
            ChartKind::from_card(&parse("chart", "kind: unknown", true)),
            ChartKind::Bar
        );

        let shown: Vec<usize> = (0..20)
            .filter(|&i| x_label_visible(i, 20, 5, Some(11)))
            .collect();
        assert!(shown.contains(&11));
        assert!(shown.contains(&19));
        assert!(shown.len() <= 7);
    }

    #[test]
    fn sort_focus_goal_ragged_rows_and_share_validation() {
        let card = parse(
            "chart",
            "title: Cache dominates\nkind: bar\nsort: desc\ngoal: 50\n\
             | Layer | Size | Note |\n\
             |---|---|---|\n\
             | Index | 20 |\n\
             | Cache | 80 | hot |\n\
             | Empty | — | missing |",
            true,
        );
        let data = ChartData::extract(&card, ChartKind::Bar);
        // Non-numeric Note column is ignored while ragged rows stay safe.
        assert_eq!(data.series.len(), 1);
        assert_eq!(data.focus_row, Some(1));
        assert_eq!(data.goal, Some(50.0));
        assert_eq!(data.sorted_order(&card), vec![1, 0, 2]);
        assert!(share_valid(&data));

        let neg_share = parse(
            "share",
            "| Part | Delta |\n|---|---|\n| A | 40 |\n| B | -10 |",
            true,
        );
        let neg_data = ChartData::extract(&neg_share, ChartKind::Share);
        assert!(!share_valid(&neg_data));

        let zero_share = parse(
            "share",
            "| Part | Count |\n|---|---|\n| A | 0 |\n| B | N/A |",
            true,
        );
        let zero_data = ChartData::extract(&zero_share, ChartKind::Share);
        assert!(!share_valid(&zero_data));

        let text_only = parse(
            "bar",
            "| Item | Status |\n|---|---|\n| A | ok |\n| B | done |",
            true,
        );
        let text_data = ChartData::extract(&text_only, ChartKind::Bar);
        assert!(!text_data.has_any_finite());
    }
}
