//! The two overview tabs stay independent of the report's date and drill-down filters.
use gpui::{Div, FontWeight, LineCap, SharedString, Stateful, canvas, div, point, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use std::f32::consts::{FRAC_PI_2, TAU};

use crate::{
    Workbench,
    pages::kit::{px_val, stroke_arc_path},
    settings::TokenUnit,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row, test_target},
    usage_live::{
        DayAggregate, ExternalQuotas, LiveUsageView, PlanCard, PlanLimit, UsageSnapshot,
        format_cost, format_reset_relative, format_tokens_unit, format_usage_day, live_agent_mark,
    },
};

const TILE_HEIGHT: f32 = 120.;

struct Account<'a> {
    title: &'a str,
    mark: Option<&'static str>,
    windows: Vec<&'a PlanLimit>,
}

impl<'a> Account<'a> {
    fn new(
        title: &'a str,
        mark: Option<&'static str>,
        limits: &'a [PlanLimit],
        now: i64,
    ) -> Option<Self> {
        let mut windows: Vec<_> = limits
            .iter()
            .filter(|l| !l.extra_usage && l.resets_at.is_none_or(|r| r > now))
            .collect();
        windows.sort_by(|a, b| used(b).total_cmp(&used(a)));
        (!windows.is_empty()).then_some(Self {
            title,
            mark,
            windows,
        })
    }

    fn ring(&self, index: usize, size: f32, left: bool, t: Theme) -> Stateful<Div> {
        let mut tips = vec![self.title.to_owned()];
        let mut arcs = Vec::new();
        for limit in &self.windows {
            let shown = if left {
                100. - used(limit)
            } else {
                used(limit)
            };
            if limit.used_percent.is_some() || limit.state == "reached" {
                tips.push(format!("{} {:.0}%", limit.label, shown));
                let color = match limit.state.as_str() {
                    "reached" => t.c("limit-bad"),
                    "warning" => t.c("limit-warn"),
                    _ => t.c("series-1"),
                };
                arcs.push((shown as f32 / 100., color));
            } else {
                tips.push(limit.label.clone());
            }
        }
        let tip: SharedString = tips.join(" · ").into();
        let label = arcs
            .first()
            .map_or_else(|| "—".to_owned(), |(v, _)| format!("{:.0}%", v * 100.));
        let center = self
            .mark
            .map(|m| icon(m, size * 0.36, agent_mark_color(m, t)));
        col()
            .id(("usage-account-ring", index))
            .flex_none()
            .gap(px(4.))
            .items_center()
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .child(
                row()
                    .relative()
                    .justify_center()
                    .size(px(size))
                    .child(
                        div().absolute().inset_0().child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    let center = point(
                                        px(px_val(bounds.origin.x) + size / 2.),
                                        px(px_val(bounds.origin.y) + size / 2.),
                                    );
                                    for (i, (share, color)) in arcs.iter().take(2).enumerate() {
                                        let radius = size / 2. - 1.6 - 5. * i as f32;
                                        if let Some(path) = stroke_arc_path(
                                            center,
                                            radius,
                                            -FRAC_PI_2,
                                            TAU - 0.001,
                                            3.,
                                            LineCap::Butt,
                                        ) {
                                            window.paint_path(path, t.c("fill-ink").opacity(0.065));
                                        }
                                        if *share > 0.
                                            && let Some(path) = stroke_arc_path(
                                                center,
                                                radius,
                                                -FRAC_PI_2,
                                                (TAU * share).min(TAU - 0.001),
                                                3.,
                                                LineCap::Round,
                                            )
                                        {
                                            window.paint_path(path, *color);
                                        }
                                    }
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .children(center),
            )
            .text_size(px(11.))
            .line_height(px(14.))
            .text_color(t.c("text-tertiary"))
            .child(label)
    }
}

fn used(limit: &PlanLimit) -> f64 {
    if limit.state == "reached" {
        100.
    } else {
        limit.used_percent.unwrap_or(0.).clamp(0., 100.)
    }
}

fn tile(id: &'static str, selected: bool, label: &'static str, t: Theme) -> Stateful<Div> {
    test_target(row(), id)
        .id(id)
        .role(gpui::Role::Tab)
        .aria_label(label)
        .aria_selected(selected)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(t.c("focus")))
        .min_w_0()
        .h(px(TILE_HEIGHT))
        .px(px(17.))
        .py(px(13.))
        .gap(px(12.))
        .rounded(px(14.))
        .border_1()
        .when(selected, |el| {
            el.bg(t.c("bg-subtle")).border_color(t.c("bg-subtle"))
        })
        .when(!selected, |el| {
            el.border_color(t.c("border-subtle"))
                .cursor_pointer()
                .hover(|s| s.border_color(t.c("border-strong")))
        })
}

fn tile_text(
    title: &'static str,
    glyph: &'static str,
    selected: bool,
    value: Div,
    foot: String,
    t: Theme,
) -> Div {
    let ink = if selected {
        t.c("fill-ink")
    } else {
        t.c("text-secondary")
    };
    col()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            row()
                .gap(px(7.))
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(ink)
                .child(icon(glyph, 14., ink))
                .child(title)
                .when(!selected, |el| {
                    el.child(icon("ArrowRight01Icon", 12., t.c("text-tertiary")))
                }),
        )
        .child(
            value
                .mt_auto()
                .line_height(px(32.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(
            div()
                .mt(px(6.))
                .truncate()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("text-secondary"))
                .child(foot),
        )
}

fn usage_summary(
    days: &[DayAggregate],
    at: Option<usize>,
    today: i64,
    unit: TokenUnit,
    t: Theme,
) -> (String, String, String) {
    let tokens = |v| format_tokens_unit(v, t.zh, unit);
    let today_label = t.tr("tokens today", "今天的 token");
    if let Some(day) = at.and_then(|i| days.get(i)) {
        let label = if day.day_ms == today {
            today_label.to_owned()
        } else {
            format_usage_day(day.day_ms, today, t)
        };
        let detail = if day.total_tokens == 0. {
            t.tr("No usage", "无用量").to_owned()
        } else {
            let count = day.parts.requests;
            let requests = crate::composer::format_live_tokens(count, t.zh, unit);
            let mut line = if t.zh {
                format!("{requests} 次请求")
            } else if count == 1 {
                "1 request".to_owned()
            } else {
                format!("{requests} requests")
            };
            if let Some(cost) = day.parts.cost.filter(|&c| c > 0.) {
                line.push_str(t.tr(" · est. ", " · 约 "));
                line.push_str(&format_cost(cost));
            }
            line
        };
        return (tokens(day.total_tokens), label, detail);
    }

    let last = days.iter().map(|d| d.total_tokens).sum::<f64>();
    let cost = days.iter().filter_map(|d| d.parts.cost).sum::<f64>();
    let foot = if last == 0. {
        t.tr("No usage in the last 30 days", "近 30 天没有用量")
            .to_owned()
    } else {
        let mut line = if t.zh {
            format!("近 30 天 {}", tokens(last))
        } else {
            format!("Last 30 days · {}", tokens(last))
        };
        if cost > 0. {
            line.push_str(t.tr(" · about ", " · 约 "));
            line.push_str(&format_cost(cost));
        }
        line
    };
    let number = tokens(days.last().map_or(0., |d| d.total_tokens));
    (number, today_label.to_owned(), foot)
}

fn recent_bars(
    days: &[DayAggregate],
    width: f32,
    reading: gpui::Entity<Option<usize>>,
    at: Option<usize>,
    t: Theme,
) -> Div {
    const HEIGHT: f32 = 44.;
    let max = days.iter().map(|d| d.total_tokens).fold(0., f64::max);
    let slots = days.iter().enumerate().map(|(i, day)| {
        let reading = reading.clone();
        let last = i + 1 == days.len();
        let active = at == Some(i);
        let height = if day.total_tokens > 0. {
            HEIGHT * ((day.total_tokens / max) as f32).max(0.06)
        } else {
            2.
        };
        let color = if active || (last && at.is_none()) {
            t.c("series-1")
        } else if last {
            t.c("series-1").opacity(0.38)
        } else {
            t.c("fill-ink")
                .opacity(if day.total_tokens > 0. { 0.15 } else { 0.08 })
        };
        let bar = row()
            .w_full()
            .h(px(HEIGHT))
            .items_end()
            .px(px(1.))
            .rounded(px(2.))
            .when(active, |el| {
                test_target(el, "usage-recent-active").bg(t.c("series-1").opacity(0.11))
            })
            .child(div().w_full().h(px(height)).rounded(px(1.5)).bg(color));
        // Keep the full column interactive, including the gaps and the tile's outer padding.
        row()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_end()
            .pb(px(16.))
            .child(bar)
            .child(
                div()
                    .id(("usage-recent", i))
                    .absolute()
                    .inset_0()
                    .when(i == 0, |el| el.left(px(-8.)))
                    .when(last, |el| el.right(px(-18.)))
                    .on_hover(move |&over, _, cx| {
                        if over || *reading.read(cx) == Some(i) {
                            reading.write(cx, over.then_some(i));
                        }
                    }),
            )
    });
    test_target(div(), "usage-recent")
        .flex_none()
        .w(px(width))
        .h(px(TILE_HEIGHT))
        .child(row().size_full().children(slots))
}

impl Workbench {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_live_usage_tiles(
        &self,
        snapshot: Option<&UsageSnapshot>,
        cards: &[PlanCard],
        external: &ExternalQuotas,
        inner: f32,
        now: i64,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let unit = self.settings.usage_token_unit;
        let stacked = inner < 886.;
        let width = if stacked { inner } else { (inner - 10.) / 2. };
        let selected = self.live_usage.view == LiveUsageView::Usage;
        let days = snapshot
            .map(UsageSnapshot::overview_days)
            .unwrap_or_default();
        let reading =
            (width >= 410. && !days.is_empty()).then(|| window.use_state(cx, |_, _| None::<usize>));
        let at = reading
            .as_ref()
            .and_then(|r| *r.read(cx))
            .filter(|&i| i < days.len());
        let (number, label, foot) = match snapshot {
            Some(snapshot) => usage_summary(&days, at, snapshot.today, unit, t),
            None => (
                "—".to_owned(),
                t.tr("tokens today", "今天的 token").to_owned(),
                t.tr("Usage unavailable", "无法读取用量").to_owned(),
            ),
        };
        let split = number.find(char::is_alphabetic).unwrap_or(number.len());
        let value = row()
            .items_baseline()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(t.c("fill-ink"))
            .child(div().text_size(px(28.)).child(number[..split].to_owned()))
            .child(div().text_size(px(17.)).child(number[split..].to_owned()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .ml(px(8.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(t.c("text-tertiary"))
                    .child(label),
            );
        let title = t.tr("Usage statistics", "用量统计");
        let usage = tile("live-usg-tile-usage", selected, title, t)
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_usage.view = LiveUsageView::Usage;
                this.live_usage.picker = None;
                cx.notify();
            }))
            .child(tile_text(
                title,
                "ChartLineData01Icon",
                selected,
                value,
                foot,
                t,
            ))
            .when_some(reading, |el, reading| {
                el.child(recent_bars(
                    &days,
                    (width - 270.).clamp(140., 216.),
                    reading,
                    at,
                    t,
                ))
            });

        let native = cards.iter().filter_map(|c| {
            Account::new(
                c.display_agent_name(),
                Some(live_agent_mark(&c.harness_id)),
                &c.limits,
                now,
            )
        });
        let auto = cards.iter().all(|c| c.limits.is_empty());
        let external = external
            .groups
            .iter()
            .filter(|g| {
                !g.hidden_because_all_merged
                    && (auto
                        || self
                            .live_usage
                            .ring_external_sources
                            .contains(&g.source.source_key))
            })
            .flat_map(|g| &g.cards)
            .filter_map(|c| Account::new(&c.title, None, &c.limits, now));
        let mut accounts: Vec<_> = native.chain(external).collect();
        accounts.sort_by(|a, b| used(b.windows[0]).total_cmp(&used(a.windows[0])));
        let reached = accounts
            .iter()
            .filter(|a| used(a.windows[0]) >= 100.)
            .count();
        let tightest = accounts.first().map(|a| a.windows[0]);
        let left = self.show_plan_limit_left();
        let (word, color) = if reached > 0 {
            (
                if t.zh {
                    format!("{reached} 个已达上限")
                } else {
                    format!("{reached} at limit")
                },
                t.c("limit-bad"),
            )
        } else if tightest.is_none_or(|l| l.used_percent.is_none()) {
            (
                t.tr("No reading", "暂无额度数据").to_owned(),
                t.c("text-tertiary"),
            )
        } else if tightest.is_some_and(|l| l.state == "warning") {
            (
                t.tr("Running low", "额度紧张").to_owned(),
                t.c("limit-warn"),
            )
        } else {
            (t.tr("All clear", "都够用").to_owned(), t.c("fill-ink"))
        };
        let detail = match tightest {
            Some(l) if l.used_percent.is_some() || l.state == "reached" => {
                let percent = if left { 100. - used(l) } else { used(l) };
                let mut line = format!(
                    "{} {percent:.0}%",
                    if left {
                        t.tr("Least left", "最紧的窗口剩余")
                    } else {
                        t.tr("Tightest window", "最紧的窗口")
                    }
                );
                if let Some(reset) = l.resets_at {
                    line.push_str(" · ");
                    line.push_str(&format_reset_relative(reset, now, t));
                }
                line
            }
            _ => t
                .tr(
                    "Subscriptions and quota providers",
                    "订阅账号与模型 API 额度",
                )
                .to_owned(),
        };
        let value = div()
            .truncate()
            .text_size(px(24.))
            .text_color(color)
            .child(word);
        let title = t.tr("Plan quota", "套餐额度");
        let size = if width < 450. { 35. } else { 44. };
        let slots = ((width - 220.).max(0.) / (size + 8.)) as usize;
        let quota = tile("live-usg-tile-quota", !selected, title, t)
            .on_click(cx.listener(|this, _, _, cx| {
                if this.live_usage.view != LiveUsageView::Quota {
                    this.live_usage.view = LiveUsageView::Quota;
                    this.live_usage.picker = None;
                    if this.live.is_some() {
                        this.refresh_live_plan_limits(None, cx);
                        this.refresh_live_external_quotas(None, false, cx);
                    }
                    cx.notify();
                }
            }))
            .child(tile_text(
                title,
                "DashboardSpeed01Icon",
                !selected,
                value,
                detail,
                t,
            ))
            .child(
                row().flex_none().gap(px(8.)).children(
                    accounts
                        .iter()
                        .take(slots)
                        .enumerate()
                        .map(|(i, a)| a.ring(i, size, left, t)),
                ),
            );
        div()
            .grid()
            .grid_cols(if stacked { 1 } else { 2 })
            .gap(px(10.))
            .child(usage)
            .child(quota)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_live::{fixture::sample_snapshot_json, local_day_start_ms};

    #[test]
    fn usage_summary_reads_one_day_in_place_of_the_month() {
        let snap: UsageSnapshot = serde_json::from_value(sample_snapshot_json()).unwrap();
        let mut days = snap.overview_days();
        days[0].day_ms = local_day_start_ms(2025, 12, 31).unwrap();
        days[1].day_ms = local_day_start_ms(2026, 1, 1).unwrap();
        let today = local_day_start_ms(2026, 1, 2).unwrap();
        days[2].day_ms = today;
        days[2].parts.requests = 1;
        days[2].parts.cost = None;
        let read = |at, zh| {
            let t = Theme {
                zh,
                dark: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: true,
                reduce_transparency: false,
            };
            usage_summary(&days, at, today, TokenUnit::Compact, t)
        };
        assert_eq!(
            read(None, true),
            (
                "7200".into(),
                "今天的 token".into(),
                "近 30 天 1.1万 · 约 $0.15".into()
            )
        );
        assert_eq!(
            read(Some(0), true),
            (
                "3600".into(),
                "2025年12月31日周三".into(),
                "3 次请求 · 约 $0.15".into()
            )
        );
        assert_eq!(
            read(Some(0), false),
            (
                "3.6K".into(),
                "Wed, Dec 31, 2025".into(),
                "3 requests · est. $0.15".into()
            )
        );
        assert_eq!(
            read(Some(1), false),
            ("0".into(), "Thu, Jan 1".into(), "No usage".into())
        );
        assert_eq!(
            read(Some(2), false),
            ("7.2K".into(), "tokens today".into(), "1 request".into())
        );
    }

    #[test]
    fn usage_quota_summary_pairs_the_tightest_limit_with_its_own_reset() {
        let limits = [(99., 9), (4., 20), (31., 80)].map(|(pct, reset)| PlanLimit {
            used_percent: Some(pct),
            resets_at: Some(reset),
            ..Default::default()
        });
        let account = Account::new("Test", None, &limits, 10).unwrap();
        assert_eq!(account.windows.len(), 2);
        assert_eq!(account.windows[0].resets_at, Some(80));
        assert_eq!(used(account.windows[0]), 31.);
    }
}
