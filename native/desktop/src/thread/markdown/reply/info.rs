//! Native GPUI renderers for informational reply cards:
//! `stats`, `usage`, `points`, `compare`, `checks`, `steps`, `facts`, and `timeline`.

mod checks;
mod common;
mod compare;
mod facts;
mod points;
mod stats;
mod steps;
mod timeline;
mod usage;

use crate::{reply_cards::ReplyCard, ui::Theme};

pub(super) fn state_badge(value: &str, t: Theme) -> Option<gpui::Div> {
    common::state_of(value).map(|state| common::state_pill(value, state, t))
}

pub(super) fn inline(value: &str, t: Theme) -> gpui::StyledText {
    common::card_text(value, None, t)
}

pub(super) fn inline_weighted(
    value: &str,
    weight: Option<gpui::FontWeight>,
    t: Theme,
) -> gpui::StyledText {
    common::card_text(value, weight, t)
}

pub(super) fn wait_bar(
    id: impl Into<gpui::ElementId>,
    width_px: Option<f32>,
    height_px: f32,
    t: Theme,
) -> gpui::AnyElement {
    common::wait_bar(id, width_px, height_px, t)
}

/// Renders the content body for an informational reply card.
/// The outer frame, title, note, table toggle, copy, and expand controls are owned by the shell.
pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    ctx: &super::MarkdownRenderCtx<'_>,
    cx: &mut gpui::Context<crate::Workbench>,
) -> gpui::Div {
    let t = ctx.theme;
    let width = if width.is_finite() && width > 0.0 {
        width
    } else {
        520.0
    };
    match card.kind.as_str() {
        "stats" => stats::render(card, id, width, t, cx),
        "usage" => usage::render(card, id, width, t, cx),
        "points" => points::render(card, id, width, t, cx),
        "compare" => compare::render(card, id, width, ctx, cx),
        "checks" => checks::render(card, id, width, t, cx),
        "steps" => steps::render(card, id, width, t, cx),
        "facts" => facts::render(card, id, width, t, cx),
        "timeline" => timeline::render(card, id, width, t, cx),
        _ => facts::render(card, id, width, t, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::{checks, common, compare, facts, points, stats, steps, timeline, usage};
    use crate::{
        reply_cards::{ReplyCard, parse},
        ui::Theme,
    };

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: true,
            reduce_transparency: false,
        }
    }

    #[test]
    fn common_parses_numbers_units_states_and_inline_markdown() {
        assert_eq!(common::to_number("$1,240.50"), Some(1240.5));
        assert_eq!(common::to_number("−12.5%"), Some(-12.5));
        assert_eq!(common::to_number("512 MB"), Some(512.0));
        assert_eq!(common::to_number("not a number"), None);

        assert_eq!(common::unit_of("512 MB"), "MB");
        assert_eq!(common::unit_of("$12"), "$");
        assert_eq!(common::unit_of("42 ms"), "ms");
        assert!(common::less_is_better("ms"));
        assert!(common::less_is_better("$"));
        assert!(common::less_is_better("毫秒"));
        assert!(!common::less_is_better("req/s"));

        assert_eq!(common::state_of("passed"), Some(common::CardState::Ok));
        assert_eq!(common::state_of("已完成"), Some(common::CardState::Ok));
        assert_eq!(
            common::state_of("Failed: timeout"),
            Some(common::CardState::Fail)
        );
        assert_eq!(
            common::state_of("警告：偏慢"),
            Some(common::CardState::Warn)
        );
        assert_eq!(common::state_of("运行中"), Some(common::CardState::Run));
        assert_eq!(common::state_of("skipped"), Some(common::CardState::Skip));
        assert_eq!(common::state_of("待处理"), Some(common::CardState::Wait));

        let (plain, spans) =
            common::parse_inline_markdown("更新 `auth.rs` 与 **核心** [文档](https://example.com)");
        assert_eq!(plain, "更新 auth.rs 与 核心 文档");
        assert_eq!(spans.len(), 3);
        assert!(spans[0].code);
        assert!(spans[1].bold);
        assert!(spans[2].link);
    }

    #[test]
    fn stats_splits_values_detects_tone_and_builds_trends() {
        let s = stats::split_value("$1,240 / mo");
        assert_eq!(s.before, "$");
        assert_eq!(s.figure, "1,240");
        assert_eq!(s.after, "/ mo");

        let s2 = stats::split_value("−18.5 ms");
        assert_eq!(s2.before, "");
        assert_eq!(s2.figure, "−18.5");
        assert_eq!(s2.after, "ms");

        assert_eq!(stats::change_tone("快了 40%"), stats::ChangeTone::Ok);
        assert_eq!(
            stats::change_tone("faster than baseline"),
            stats::ChangeTone::Ok
        );
        assert_eq!(stats::change_tone("超时 12%"), stats::ChangeTone::Bad);
        assert_eq!(stats::change_tone("over budget"), stats::ChangeTone::Bad);
        assert_eq!(
            stats::change_tone("+120 vs last week"),
            stats::ChangeTone::Neutral
        );

        assert_eq!(
            stats::trend_of("10, 20, 35, 30"),
            vec![10.0, 20.0, 35.0, 30.0]
        );
        assert!(stats::trend_of("10, 20").is_empty());
        assert_eq!(stats::grid_columns(4, 380.0), 2);
        assert_eq!(stats::grid_columns(4, 640.0), 4);
        assert_eq!(stats::grid_columns(3, 250.0), 1);

        let pts = [(0.0, 20.0), (10.0, 10.0), (20.0, 10.0), (30.0, 30.0)];
        let tangents = stats::monotone_tangents(&pts);
        assert_eq!(tangents.len(), 4);
        assert!(tangents.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn usage_normalizes_cross_units_thresholds_and_notes() {
        let pct = usage::percent_of("512 MB", "2 GB").expect("MB/GB percentage");
        assert!((pct - 25.6).abs() < 0.01);

        let kib = usage::percent_of("512 MiB", "1 GiB").expect("MiB/GiB percentage");
        assert!((kib - 50.0).abs() < 0.01);

        let zh = usage::percent_of("7.5 万", "10 万").expect("Chinese unit percentage");
        assert!((zh - 75.0).abs() < 0.01);
        assert_eq!(usage::usage_level(Some(zh)), usage::UsageLevel::Warn);
        assert_eq!(usage::usage_level(Some(92.0)), usage::UsageLevel::Bad);
        assert_eq!(usage::usage_level(Some(40.0)), usage::UsageLevel::Normal);

        assert_eq!(usage::percent_of("68%", ""), Some(68.0));
        assert_eq!(
            usage::clean_usage_note("已用 82%，预计周五满"),
            "预计周五满"
        );
        assert_eq!(
            usage::clean_usage_note("used 91%, clean old logs"),
            "clean old logs"
        );

        let card = parse(
            "usage",
            "| Item | Used | Note | Quota |\n|---|---|---|---|\n| Disk | 90 GB | logs | 100 GB |",
            true,
        );
        assert_eq!(usage::limit_column_of(&card), 3);
    }

    #[test]
    fn points_and_facts_adapt_layout_focus_and_copyability() {
        let points_card = parse(
            "points",
            "title: Cache hit rate drove the speedup\n| Point | Why | Figure |\n|---|---|---|\n| Cache hit rate | Avoids disk scan | 94% |\n| Batch IPC | Fewer hops | −60% |",
            true,
        );
        let wide = points::compute_layout(&points_card, 620.0);
        assert!(wide.figures);
        assert!(!wide.two_columns);
        let names = vec!["Cache hit rate".to_owned(), "Batch IPC".to_owned()];
        assert_eq!(
            common::focus_of(&points_card, &names).as_deref(),
            Some("Cache hit rate")
        );

        let two_col_points = parse(
            "points",
            "| Point | Why |\n|---|---|\n| Fast | Low latency |\n| Safe | Sandboxed |",
            true,
        );
        assert!(points::compute_layout(&two_col_points, 620.0).two_columns);
        assert!(!points::compute_layout(&two_col_points, 420.0).two_columns);

        let facts_card = parse(
            "facts",
            "| Name | Value |\n|---|---|\n| Host | `10.0.1.42:8080` |\n| Status | Healthy |\n| Commit | a1b2c3d4 |\n| Notes | A very long description that should expand to full width in two-column mode when room is tight |",
            true,
        );
        let entries = facts::read_facts(&facts_card);
        assert!(entries[0].copyable);
        assert!(!entries[1].copyable);
        assert!(entries[2].copyable);
        assert!(!entries[3].copyable);

        let wide_layout = facts::compute_layout(&entries, true, 640.0);
        assert!(wide_layout.two_columns);
        assert!(wide_layout.whole[3]);
        assert!(!wide_layout.whole[1]);

        let narrow_layout = facts::compute_layout(&entries, true, 280.0);
        assert!(!narrow_layout.two_columns);
        assert!(narrow_layout.stacked);
    }

    #[test]
    fn compare_detects_winners_marks_and_best_option() {
        assert_eq!(compare::classify_cell("支持"), compare::CompareMark::Yes);
        assert_eq!(compare::classify_cell("✓"), compare::CompareMark::Yes);
        assert_eq!(compare::classify_cell("×"), compare::CompareMark::NoDash);
        assert_eq!(
            compare::classify_cell("不支持"),
            compare::CompareMark::NoText
        );
        assert_eq!(compare::classify_cell("45 ms"), compare::CompareMark::Plain);

        let latency = vec![
            "Latency".into(),
            "120 ms".into(),
            "45 ms".into(),
            "90 ms".into(),
        ];
        assert_eq!(compare::winner_index(&latency), Some(1));

        let tie = vec!["Latency".into(), "45 ms".into(), "45 ms".into()];
        assert_eq!(compare::winner_index(&tie), None);

        let mixed_units = vec!["Size".into(), "10 KB".into(), "1 MB".into()];
        assert_eq!(compare::winner_index(&mixed_units), None);

        let card = parse(
            "compare",
            "| Feature | SQLite (推荐) | Postgres |\n|---|---|---|\n| Cold start | 12 ms | 180 ms |",
            true,
        );
        assert_eq!(card.option("best"), "SQLite");
        assert_eq!(compare::winner_index(&card.rows[0]), Some(0));
    }

    #[test]
    fn checks_and_steps_parse_counts_states_and_diff_lines() {
        let card = parse(
            "checks",
            "time: 1.8s\n| Check | State | Detail | Time |\n|---|---|---|---|\n| Unit suite | 18 passed | Core parser | 420ms |\n| Auth test | failed | Token mismatch\\nExpected: 200\\nReceived: 401 | 120ms |\n| Lint | warn | 2 unused vars | 80ms |",
            true,
        );
        let items = checks::read_checks(&card);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].state, common::CardState::Ok);
        assert_eq!(items[0].count, 18);
        assert_eq!(items[0].aside, "420ms");
        assert_eq!(items[1].state, common::CardState::Fail);

        let sum = checks::count_checks(&items);
        assert_eq!(sum.ok, 18);
        assert_eq!(sum.fail, 1);
        assert_eq!(sum.warn, 1);
        assert_eq!(sum.total(), 20);

        let large = parse(
            "checks",
            &format!(
                "|Name|State|\n|A|{0} passed|\n|B|{0} passed|\n|C|failed|",
                usize::MAX
            ),
            true,
        );
        let counts = checks::count_checks(&checks::read_checks(&large));
        assert_eq!(counts.ok, 2 * usize::MAX as u128);
        assert_eq!(counts.total(), counts.ok + 1);

        let detail_lines = checks::split_detail_lines(&items[1].detail);
        assert_eq!(detail_lines.len(), 3);
        assert!(checks::is_received_line(&detail_lines[2]));
        assert!(!checks::is_received_line(&detail_lines[1]));

        let steps_card = parse("steps", "- [x] Build\n- [ ] Verify\n", true);
        assert_eq!(
            steps::step_states(&steps_card),
            vec![common::CardState::Ok, common::CardState::Wait]
        );
    }

    #[test]
    fn timeline_handles_incidents_and_agenda_gaps_clashes_and_now() {
        let incident = parse(
            "timeline",
            "| Time | What | Detail | State |\n|---|---|---|---|\n| 14:00 | Deploy v2 | Rolled out | done |\n| 14:10 | Errors spiked | 5xx on checkout | outage |\n| 14:22 | Rollback started | Reverted to v1 | — |\n| 14:32 | Traffic back to normal | Error rate 0% | — |",
            true,
        );
        assert!(!timeline::is_agenda(&incident));
        let moments = timeline::read_moments(&incident);
        assert_eq!(moments[1].tone, Some(timeline::MomentTone::Bad));
        assert_eq!(moments[3].tone, Some(timeline::MomentTone::Ok));
        assert_eq!(
            timeline::hurt_spans(&moments),
            vec![false, true, true, false]
        );
        assert_eq!(
            timeline::timeline_summary(&moments, test_theme(false)),
            Some(("Down 22 min".to_owned(), true))
        );
        assert_eq!(
            timeline::timeline_summary(&moments, test_theme(true)),
            Some(("故障持续 22 分钟".to_owned(), true))
        );

        let agenda = parse(
            "timeline",
            "now: 10:15\n| Time | What | Detail | State |\n|---|---|---|---|\n| 09:00-09:30 | Standup | Team sync | fixed |\n| 10:00-11:00 | Design review | Room B | confirmed |\n| 10:45-11:30 | 1:1 | Overlap check | — |\n| 12:00-13:00 | 午休 | | 空档 |",
            true,
        );
        assert!(timeline::is_agenda(&agenda));
        let slots = timeline::read_slots(&agenda);
        assert_eq!(slots.len(), 4);
        assert!(slots[3].free);
        let items =
            timeline::build_agenda_items(&slots, timeline::minutes_of(agenda.option("now")));
        // Expect: Standup (past), auto 30m Free gap, Design review (ongoing, 45m left), 1:1 (clash), auto 30m Free gap, Lunch (explicit free).
        assert!(items.iter().any(|it| matches!(
            it,
            timeline::AgendaItem::Event {
                ongoing: true,
                remaining_mins: Some(45),
                ..
            }
        )));
        assert!(
            items
                .iter()
                .any(|it| matches!(it, timeline::AgendaItem::Event { clash: true, .. }))
        );
        assert!(items.iter().any(|it| matches!(
            it,
            timeline::AgendaItem::Free {
                explicit: false,
                span_mins: 30,
                ..
            }
        )));
        assert_eq!(
            timeline::agenda_summary(&slots, test_theme(true)),
            Some("3 项日程 · 共 2 小时 15 分钟".to_owned())
        );

        let empty = ReplyCard::default();
        assert!(!timeline::is_agenda(&empty));
    }
}
