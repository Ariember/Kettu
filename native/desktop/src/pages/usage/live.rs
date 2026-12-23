//! Real local-host usage dashboard rendered in GPUI `--live` mode.
//! Never synthesizes placeholder figures when data is empty, loading or failed.
use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    AnyElement, Div, FontWeight, Hsla, LineCap, PathBuilder, SharedString, div, point, prelude::*,
    px,
};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};
use time::OffsetDateTime;

use super::{BreakdownDim, LimitView, USAGE_SIDE};
use crate::{
    Workbench,
    host::live as host_live,
    pages::kit::{
        action_btn, card_shadow, mix, pill_badge, px_val, seg_btn, seg_track, stroke_arc_path,
    },
    settings::TokenUnit,
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
    usage_live::{
        CardProvenanceMeta, DayAggregate, ExternalQuotaCard, ExternalQuotaGroup, ExternalQuotas,
        FiguresSummary, LiveBreakdownDim, LiveMetric, LiveRange, LiveScope, LiveUsageView,
        PlanCard, PlanLimit, QuotaProvenance, QuotaSortMode, ResetAheadEntry, ScanProgress,
        TrendBucket, TrendUnit, UsagePicker, UsageSnapshot, UsageStatus, aggregate_days,
        calendar_month_days, compute_breakdown, compute_figures, compute_heatmap,
        compute_hourly_figures_so_far, compute_resets_ahead, compute_time_of_day, compute_trend,
        compute_window_pace, display_agent_name, format_bytes_compact, format_cost,
        format_count_compact, format_custom_range_label, format_delta_pct, format_local_date,
        format_local_month_day, format_relative_ago, format_reset_relative, format_reset_short,
        format_tokens_unit, live_agent_mark, local_add_days_ms, local_date_parts,
        local_day_start_ms, local_utc_offset_label, reorder_card_keys, shift_year_month,
        sort_plan_cards, usage_error_label,
    },
};

const IMPORT_SHOWN_BYTES: u64 = 50_000_000;

fn series_color(index: usize, t: Theme) -> Hsla {
    match index % 6 {
        0 => t.c("series-1"),
        1 => t.c("series-2"),
        2 => t.c("series-3"),
        3 => t.c("series-4"),
        4 => t.c("series-5"),
        _ => t.c("series-6"),
    }
}

fn agent_series_color(agent_id: &str, agents: &[String], t: Theme) -> Hsla {
    let idx = agents
        .iter()
        .position(|a| a == agent_id)
        .unwrap_or(agents.len());
    series_color(idx, t)
}

fn now_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

impl Workbench {
    pub(super) fn render_live_usage_page(
        &mut self,
        width: f32,
        height: f32,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_live_usage_loaded(cx);
        if self.live_usage.view == LiveUsageView::Usage {
            self.sync_usage_plugin_cards(cx);
        }

        let t = self.theme;
        let container_width = width - SCROLLBAR_WIDTH;
        let narrow = container_width <= 940.0;
        // The web page's 12-column grid: charts take 8 columns, their neighbours 4.
        let inner = (container_width - 2.0 * USAGE_SIDE).min(1200.0);
        let side_w = (inner - 11.0 * 12.0) / 12.0 * 4.0 + 3.0 * 12.0;

        let page = div()
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .pl(px(USAGE_SIDE))
            .pr(px(USAGE_SIDE + SCROLLBAR_WIDTH))
            .pb(px(24.0));

        let host_error = self.live.as_ref().and_then(|l| l.error.as_deref());
        let ready = self.services_ready();
        let has_snapshot = self.live_usage.snapshot.is_some();
        let unavailable = self.live_usage.status().is_some_and(|s| s.unavailable);

        if let Some(reason) = host_error
            && !has_snapshot
        {
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(false, cx))
                .child(self.render_live_notice_card(
                    t.tr("Local services unavailable", "本机服务不可用"),
                    host_live::label(reason, t),
                    Some(("live-usage-reconnect", t.tr("Reconnect", "重新连接"), true)),
                    cx,
                ));
            return page
                .id("live-usage-host-err")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        if !ready && !has_snapshot {
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(true, cx))
                .child(render_live_loading_skeleton(narrow, t));
            return page
                .id("live-usage-connecting")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        if unavailable {
            let now = now_ms();
            let view = self.live_usage.view;
            let plan_cards = self.live_usage.plan_cards().to_vec();
            let external = self.live_usage.external_quotas().clone();
            let tiles = self.render_live_usage_tiles(None, &plan_cards, &external, narrow, now, cx);
            let body = if view == LiveUsageView::Quota {
                self.render_live_quota_view(&plan_cards, &external, &[], inner, now, cx)
            } else {
                self.render_live_notice_card(
                    t.tr("The usage could not be read", "无法读取用量"),
                    t.tr(
                        "The usage database cannot be read. Restart Kettu to recover.",
                        "无法读取用量数据库，请重启 Kettu 后重试。",
                    ),
                    Some(("live-usage-retry-unavail", t.tr("Retry", "重试"), false)),
                    cx,
                )
            };
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(false, cx))
                .child(tiles)
                .child(body);
            let menu = self.render_usage_picker(None, cx);
            return page
                .id("live-usage-unavailable")
                .overflow_y_scrollbar()
                .child(content)
                .when_some(menu, |el, m| el.child(m))
                .into_any_element();
        }

        let Some(snapshot) = self.live_usage.snapshot.as_ref() else {
            let body = if let Some(code) = self.live_usage.error.as_deref() {
                self.render_live_notice_card(
                    t.tr("The usage could not be read", "无法读取用量"),
                    usage_error_label(code, t),
                    Some(("live-usage-retry-init", t.tr("Retry", "重试"), false)),
                    cx,
                )
            } else {
                render_live_loading_skeleton(narrow, t)
            };
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(self.live_usage.is_loading(), cx))
                .child(body);
            return page
                .id("live-usage-initial")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        };

        let status = self.live_usage.status().unwrap_or(&snapshot.status);
        let active_scan = status
            .scanning
            .as_ref()
            .filter(|s| s.bytes >= IMPORT_SHOWN_BYTES);
        let empty = snapshot.summary.first.is_none() && !self.live_usage.is_narrowed();
        let now = now_ms();
        let active_view = self.live_usage.view;

        if empty {
            let tiles = self.render_live_usage_tiles(
                None,
                &snapshot.limits,
                &snapshot.external_quotas,
                narrow,
                now,
                cx,
            );
            let mut content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(self.live_usage.is_loading(), cx))
                .child(tiles);
            if active_view == LiveUsageView::Quota {
                content = content.child(self.render_live_quota_view(
                    &snapshot.limits,
                    &snapshot.external_quotas,
                    &snapshot.unreported_agents,
                    inner,
                    now,
                    cx,
                ));
            } else {
                let empty_body = if let Some(scan) = status.scanning.as_ref() {
                    render_live_import_progress(
                        scan,
                        &status.found_agents,
                        status.log_earliest,
                        &snapshot.agent_names,
                        true,
                        t,
                    )
                } else {
                    self.render_live_first_run(status.from_computer, cx)
                };
                let plugin_cards = self.render_usage_plugin_cards(inner, cx);
                content = content
                    .when_some(self.live_usage.error.as_deref(), |el, code| {
                        el.child(self.render_live_notice_card(
                            t.tr("The usage could not be read", "无法读取用量"),
                            usage_error_label(code, t),
                            Some(("live-usage-retry-empty", t.tr("Retry", "重试"), false)),
                            cx,
                        ))
                    })
                    .child(empty_body)
                    .when_some(plugin_cards, |el, cards| el.child(cards));
            }
            let menu = self.render_usage_picker(Some(snapshot), cx);
            return page
                .id("live-usage-empty")
                .overflow_y_scrollbar()
                .child(content)
                .when_some(menu, |el, m| el.child(m))
                .into_any_element();
        }

        let agent_flt = self.live_usage.agent_filter.as_deref();
        let metric = self.live_usage.metric;
        let scope = self.live_usage.scope;
        let unit = self.settings.usage_token_unit;
        let days = aggregate_days(&snapshot.summary, &snapshot.starts, agent_flt);
        let figures = compute_figures(&days, snapshot.range_from, snapshot.range_to);

        let top_bar = self.render_live_top_bar(snapshot, status, now, cx);
        let tiles = self.render_live_usage_tiles(
            Some(&figures),
            &snapshot.limits,
            &snapshot.external_quotas,
            narrow,
            now,
            cx,
        );

        let mut stack = col()
            .w_full()
            .max_w(px(1200.0))
            .mx_auto()
            .gap(px(12.0))
            .child(top_bar)
            .child(tiles);

        if active_view == LiveUsageView::Quota {
            stack = stack.child(self.render_live_quota_view(
                &snapshot.limits,
                &snapshot.external_quotas,
                &snapshot.unreported_agents,
                inner,
                now,
                cx,
            ));
            let menu = self.render_usage_picker(Some(snapshot), cx);
            return page
                .id("live-usage-quota-scroll")
                .overflow_y_scrollbar()
                .child(stack)
                .when_some(menu, |el, m| el.child(m))
                .into_any_element();
        }

        let hourly_span = compute_hourly_figures_so_far(snapshot, agent_flt, now);
        let before_figures = compute_previous_figures(snapshot, &days, agent_flt);
        let (trend_unit, trend_bars, trend_avg) =
            compute_trend(snapshot, &days, agent_flt, metric, scope, now);
        let usage_toolbar = self.render_live_usage_toolbar(snapshot, cx);
        let figures_grid = render_live_figures(
            snapshot,
            &figures,
            hourly_span.as_ref(),
            before_figures.as_ref(),
            &days,
            scope,
            unit,
            narrow,
            t,
        );
        let trend_card = self.render_live_trend_card(
            snapshot,
            trend_unit,
            &trend_bars,
            trend_avg,
            metric,
            scope,
            unit,
            now,
            cx,
        );
        let breakdown_card =
            self.render_live_breakdown_card(snapshot, &figures, metric, scope, unit, cx);
        let charts_row = if narrow {
            col().gap(px(12.0)).child(trend_card).child(breakdown_card)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(trend_card))
                .child(div().w(px(side_w)).flex_none().child(breakdown_card))
        };

        let activity_w = if narrow { inner } else { inner - side_w - 12.0 };
        let activity_card =
            self.render_live_activity_card(snapshot, &days, metric, scope, unit, activity_w, cx);
        let tod_card = render_live_time_of_day_card(snapshot, agent_flt, metric, scope, unit, t);
        let activity_row = if narrow {
            col().gap(px(12.0)).child(activity_card).child(tod_card)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(activity_card))
                .child(div().w(px(side_w)).flex_none().child(tod_card))
        };

        let plugin_cards = self.render_usage_plugin_cards(inner, cx);
        let footnote = render_live_footnote(snapshot, &figures, unit, t);

        stack = stack.child(usage_toolbar);
        if self.live_usage.error.is_some() {
            stack = stack.child(self.render_live_notice_card(
                t.tr("The usage could not be read", "无法读取用量"),
                t.tr(
                    "The figures below are the last ones read.",
                    "下面是上次读取到的数据。",
                ),
                Some(("live-usage-retry-kept", t.tr("Retry", "重试"), false)),
                cx,
            ));
        }
        if !status.from_computer {
            stack = stack.child(self.render_live_computer_banner(cx));
        }
        if let Some(scan) = active_scan {
            stack = stack.child(render_live_import_progress(
                scan,
                &status.found_agents,
                status.log_earliest,
                &snapshot.agent_names,
                false,
                t,
            ));
        }

        stack = stack
            .child(figures_grid)
            .child(charts_row)
            .child(activity_row)
            .when_some(plugin_cards, |el, cards| el.child(cards))
            .child(footnote);

        let menu = self.render_usage_picker(Some(snapshot), cx);
        page.id("live-usage-main-scroll")
            .overflow_y_scrollbar()
            .child(stack)
            .when_some(menu, |el, m| el.child(m))
            .into_any_element()
    }

    fn render_live_bare_header(&self, loading: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let syncing = self.live_usage.is_syncing();
        let ready = self.services_ready();
        row()
            .flex_wrap()
            .justify_between()
            .min_h(px(52.0))
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Usage", "用量")),
                    )
                    .when(loading, |el| {
                        el.child(pill_badge(
                            t.tr("Loading…", "载入中…"),
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ))
                    }),
            )
            .when(ready, |el| {
                el.child(
                    action_btn(
                        "live-usg-bare-refresh",
                        Some("RefreshIcon"),
                        if syncing {
                            t.tr("Refreshing…", "刷新中…")
                        } else {
                            t.tr("Refresh", "刷新")
                        },
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.live_usage.is_loading() {
                            this.request_live_usage(true, cx);
                        }
                    })),
                )
            })
    }

    fn render_live_notice_card(
        &self,
        title: &'static str,
        body: &'static str,
        action: Option<(&'static str, &'static str, bool)>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(12.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(10.0))
                    .child(icon("Alert02Icon", 16.0, t.c("danger")))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(17.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .line_height(px(17.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(body),
                            ),
                    ),
            )
            .when_some(action, |el, (id, label, reconnect)| {
                el.child(
                    action_btn(id, Some("RefreshIcon"), label, false, t).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if reconnect {
                                this.retry_live(this.active, window, cx);
                            } else {
                                this.request_live_usage(false, cx);
                            }
                        },
                    )),
                )
            })
    }

    fn render_live_computer_banner(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(11.0))
            .rounded(px(12.0))
            .bg(t.c("usage-well"))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(10.0))
                    .child(icon("DatabaseIcon", 16.0, t.c("text-secondary")))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(17.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Only counting Kettu sessions right now",
                                        "当前仅统计 Kettu 内的用量记录",
                                    )),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .line_height(px(17.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "To include earlier history and CLI usage from Claude Code, Codex, Antigravity, OpenCode and Pi, count usage from this computer’s logs.",
                                        "要算上安装前和在终端里的历史用量（Claude Code、Codex、Antigravity、OpenCode、Pi 等），请开启从本机智能体日志统计。",
                                    )),
                            ),
                    ),
            )
            .child(
                action_btn(
                    "live-usage-enable-computer",
                    Some("DatabaseIcon"),
                    t.tr("Count usage on this computer", "统计本机用量"),
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.enable_usage_from_computer(cx);
                })),
            )
    }

    fn toggle_usage_picker(
        &mut self,
        kind: UsagePicker,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.live_usage.picker = match self.live_usage.picker {
            Some((open, _)) if open == kind => None,
            _ => Some((kind, window.mouse_position())),
        };
        cx.notify();
    }

    /// The agent, source, quota-sort or custom date-range popover under its trigger button.
    fn render_usage_picker(
        &self,
        snapshot: Option<&UsageSnapshot>,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let (kind, at) = self.live_usage.picker?;
        if kind == UsagePicker::DateRange {
            return Some(self.render_date_range_popover(snapshot, at, cx));
        }
        struct PickerItem {
            label: SharedString,
            desc: Option<&'static str>,
            mark: Option<&'static str>,
            selected: bool,
            value: Option<String>,
        }
        let items: Vec<PickerItem> = match kind {
            UsagePicker::Agent => {
                let snapshot = snapshot?;
                let current = self.live_usage.agent_filter.as_deref();
                std::iter::once(PickerItem {
                    label: t.tr("All agents", "全部智能体").into(),
                    desc: None,
                    mark: None,
                    selected: current.is_none(),
                    value: None,
                })
                .chain(snapshot.summary.agents.iter().map(|a| PickerItem {
                    label: display_agent_name(a, &snapshot.agent_names).into(),
                    desc: None,
                    mark: Some(live_agent_mark(a)),
                    selected: current == Some(a.as_str()),
                    value: Some(a.clone()),
                }))
                .collect()
            }
            UsagePicker::Source => {
                let scope = self.live_usage.scope;
                vec![
                    PickerItem {
                        label: t.tr("Logs + Kettu", "日志 + Kettu").into(),
                        desc: Some(t.tr(
                            "Kettu and each agent’s own logs",
                            "Kettu 和各智能体自己的日志",
                        )),
                        mark: None,
                        selected: scope == LiveScope::Computer,
                        value: Some("computer".into()),
                    },
                    PickerItem {
                        label: t.tr("Kettu only", "仅 Kettu").into(),
                        desc: Some(t.tr("Only turns run in Kettu", "只算 Kettu 运行的轮次")),
                        mark: None,
                        selected: scope == LiveScope::Kettu,
                        value: Some("kettu".into()),
                    },
                ]
            }
            UsagePicker::QuotaSort => {
                let current = self.live_usage.quota_sort;
                QuotaSortMode::ALL
                    .into_iter()
                    .map(|mode| PickerItem {
                        label: mode.label(t).into(),
                        desc: (mode == QuotaSortMode::Custom).then_some(t.tr(
                            "Reorder cards with arrow buttons",
                            "使用卡片右上角箭头自定义顺序",
                        )),
                        mark: None,
                        selected: current == mode,
                        value: Some(mode.as_wire().into()),
                    })
                    .collect()
            }
            UsagePicker::DateRange => unreachable!(),
        };
        let mut panel = col()
            .id("live-usg-picker")
            .occlude()
            .min_w(px(
                if matches!(kind, UsagePicker::Source | UsagePicker::QuotaSort) {
                    232.0
                } else {
                    180.0
                },
            ))
            .p(px(4.0))
            .gap(px(2.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.live_usage.picker = None;
                cx.notify();
            }));
        for (
            i,
            PickerItem {
                label,
                desc,
                mark,
                selected,
                value,
            },
        ) in items.into_iter().enumerate()
        {
            panel = panel.child(
                row()
                    .id(("live-usg-picker-item", i))
                    .role(gpui::Role::MenuItem)
                    .min_h(px(if desc.is_some() { 42.0 } else { 30.0 }))
                    .px(px(8.0))
                    .py(px(if desc.is_some() { 5.0 } else { 0.0 }))
                    .gap(px(8.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .when_some(mark, |el, m| {
                        el.child(icon(m, 15.0, agent_mark_color(m, t)))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(label),
                            )
                            .when_some(desc, |el, d| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(d),
                                )
                            }),
                    )
                    .when(selected, |el| {
                        el.child(icon("Tick02Icon", 14.0, t.c("control-on")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_usage.picker = None;
                        match kind {
                            UsagePicker::Agent => {
                                this.live_usage.agent_filter = value.clone();
                                this.live_usage.breakdown_expanded = false;
                                cx.notify();
                            }
                            UsagePicker::Source => {
                                let next = if value.as_deref() == Some("kettu") {
                                    LiveScope::Kettu
                                } else {
                                    LiveScope::Computer
                                };
                                if this.live_usage.scope != next {
                                    this.live_usage.scope = next;
                                    this.live_usage.breakdown_expanded = false;
                                    this.request_live_usage(false, cx);
                                } else {
                                    cx.notify();
                                }
                            }
                            UsagePicker::QuotaSort => {
                                let next = match value.as_deref() {
                                    Some("reset") => QuotaSortMode::Reset,
                                    Some("name") => QuotaSortMode::Name,
                                    Some("custom") => QuotaSortMode::Custom,
                                    _ => QuotaSortMode::Risk,
                                };
                                if next == QuotaSortMode::Custom
                                    && this.live_usage.card_order.is_empty()
                                {
                                    let now = now_ms();
                                    let valid: Vec<&PlanCard> = this
                                        .live_usage
                                        .plan_cards()
                                        .iter()
                                        .filter(|c| !c.limits.is_empty())
                                        .collect();
                                    let ordered = sort_plan_cards(
                                        &valid,
                                        this.live_usage.quota_sort,
                                        now,
                                        &[],
                                    );
                                    this.live_usage.card_order = ordered
                                        .into_iter()
                                        .map(|c| c.card_key().to_owned())
                                        .collect();
                                }
                                this.live_usage.quota_sort = next;
                                this.save_live_quota_prefs(cx);
                                cx.notify();
                            }
                            UsagePicker::DateRange => {}
                        }
                    })),
            );
        }
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(at + gpui::point(px(-12.0), px(14.0)))
                    .anchor(gpui::Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(panel),
            )
            .with_priority(100)
            .into_any_element(),
        )
    }

    fn render_date_range_popover(
        &self,
        snapshot: Option<&UsageSnapshot>,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let now = now_ms();
        let (today_y, today_m, today_d) = local_date_parts(now);
        let today_ms = local_day_start_ms(today_y, today_m, today_d).unwrap_or(now);
        let (view_y, view_m) = self
            .live_usage
            .custom_calendar_ym
            .unwrap_or((today_y, today_m));
        let (lead_cells, days_in_month) = calendar_month_days(view_y, view_m);

        let mut active_days_set = std::collections::BTreeSet::<i64>::new();
        if let Some(snap) = snapshot {
            for d in aggregate_days(
                &snap.summary,
                &snap.starts,
                self.live_usage.agent_filter.as_deref(),
            ) {
                if d.total_tokens > 0.0 {
                    active_days_set.insert(d.day_ms);
                }
            }
        }

        let draft = self.live_usage.custom_draft_from_ms;
        let active_from = draft.or(self.live_usage.custom_from_ms);
        let active_to = if draft.is_some() {
            draft
        } else {
            self.live_usage.custom_to_ms
        };

        let yesterday_ms = local_add_days_ms(today_ms, -1);
        let last14_from = local_add_days_ms(today_ms, -13);
        let this_month_from = local_day_start_ms(today_y, today_m, 1).unwrap_or(today_ms);
        let (prev_y, prev_m) = shift_year_month(today_y, today_m, -1);
        let (_, prev_days) = calendar_month_days(prev_y, prev_m);
        let last_month_from = local_day_start_ms(prev_y, prev_m, 1).unwrap_or(today_ms);
        let last_month_to = local_day_start_ms(prev_y, prev_m, prev_days).unwrap_or(today_ms);

        let presets: [(&str, i64, i64); 4] = [
            (t.tr("Yesterday", "昨天"), yesterday_ms, yesterday_ms),
            (t.tr("Last 14d", "近 14 天"), last14_from, today_ms),
            (t.tr("This month", "本月"), this_month_from, today_ms),
            (t.tr("Last month", "上月"), last_month_from, last_month_to),
        ];

        let preset_row =
            row()
                .flex_wrap()
                .gap(px(4.0))
                .children(
                    presets
                        .into_iter()
                        .enumerate()
                        .map(|(pi, (lbl, p_from, p_to))| {
                            div()
                                .id(("live-usg-cal-preset", pi))
                                .h(px(24.0))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .rounded(px(6.0))
                                .bg(t.c("bg-subtle"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(lbl)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_usage.range = LiveRange::Custom;
                                    this.live_usage.custom_from_ms = Some(p_from);
                                    this.live_usage.custom_to_ms = Some(p_to);
                                    this.live_usage.custom_draft_from_ms = None;
                                    this.live_usage.picker = None;
                                    this.live_usage.selected_day_ms = None;
                                    this.live_usage.breakdown_expanded = false;
                                    this.request_live_usage(false, cx);
                                }))
                        }),
                );

        let month_title: SharedString = if t.zh {
            format!("{view_y} 年 {view_m} 月").into()
        } else {
            format!("{} {view_y}", month_label(view_m, t)).into()
        };
        let can_next_month = (view_y, view_m) < (today_y, today_m);
        let nav_bar = row()
            .justify_between()
            .items_center()
            .child(
                row()
                    .id("live-usg-cal-prev")
                    .size(px(24.0))
                    .justify_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(icon("ArrowLeft01Icon", 13.0, t.c("text-secondary")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_usage.custom_calendar_ym =
                            Some(shift_year_month(view_y, view_m, -1));
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(month_title),
            )
            .child(
                row()
                    .id("live-usg-cal-next")
                    .size(px(24.0))
                    .justify_center()
                    .rounded(px(6.0))
                    .when(can_next_month, |el| {
                        el.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                    })
                    .opacity(if can_next_month { 1.0 } else { 0.35 })
                    .child(icon("ArrowRight01Icon", 13.0, t.c("text-secondary")))
                    .when(can_next_month, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.live_usage.custom_calendar_ym =
                                Some(shift_year_month(view_y, view_m, 1));
                            cx.notify();
                        }))
                    }),
            );

        let weekdays = [
            t.tr("Mo", "一"),
            t.tr("Tu", "二"),
            t.tr("We", "三"),
            t.tr("Th", "四"),
            t.tr("Fr", "五"),
            t.tr("Sa", "六"),
            t.tr("Su", "日"),
        ];
        let weekday_row =
            div()
                .grid()
                .grid_cols(7)
                .gap(px(2.0))
                .children(weekdays.into_iter().map(|wd| {
                    div()
                        .h(px(20.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(wd)
                }));

        let mut grid = div().grid().grid_cols(7).gap(px(2.0));
        for _ in 0..lead_cells {
            grid = grid.child(div().size(px(30.0)));
        }
        for day in 1..=days_in_month {
            let Some(day_ms) = local_day_start_ms(view_y, view_m, day) else {
                continue;
            };
            let future = day_ms > today_ms;
            let is_end = active_from == Some(day_ms) || active_to == Some(day_ms);
            let in_span = match (active_from, active_to) {
                (Some(a), Some(b)) => day_ms >= a.min(b) && day_ms <= a.max(b),
                _ => false,
            };
            let has_usage = active_days_set.contains(&day_ms);
            grid = grid.child(
                col()
                    .id(("live-usg-cal-day", usize::from(day)))
                    .size(px(30.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .when(is_end, |el| el.bg(t.c("accent")))
                    .when(!is_end && in_span, |el| el.bg(t.c("bg-selected")))
                    .when(!future && !is_end, |el| {
                        el.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                    })
                    .when(!future && is_end, |el| el.cursor_pointer())
                    .opacity(if future { 0.35 } else { 1.0 })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(14.0))
                            .font_weight(if is_end || day_ms == today_ms {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_end {
                                t.c("on-fill")
                            } else {
                                t.c("text-primary")
                            })
                            .child(day.to_string()),
                    )
                    .child(div().size(px(3.5)).rounded(px(2.0)).bg(if has_usage {
                        if is_end {
                            t.c("on-fill")
                        } else {
                            t.c("accent")
                        }
                    } else {
                        Hsla::transparent_black()
                    }))
                    .when(!future, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(first_ms) = this.live_usage.custom_draft_from_ms.take() {
                                let (from_ms, to_ms) = if day_ms < first_ms {
                                    (day_ms, first_ms)
                                } else {
                                    (first_ms, day_ms)
                                };
                                this.live_usage.range = LiveRange::Custom;
                                this.live_usage.custom_from_ms = Some(from_ms);
                                this.live_usage.custom_to_ms = Some(to_ms);
                                this.live_usage.picker = None;
                                this.live_usage.selected_day_ms = None;
                                this.live_usage.breakdown_expanded = false;
                                this.request_live_usage(false, cx);
                            } else {
                                this.live_usage.custom_draft_from_ms = Some(day_ms);
                                cx.notify();
                            }
                        }))
                    }),
            );
        }

        let hint: SharedString = match draft {
            Some(start) => {
                let d = format_local_month_day(start, t);
                if t.zh {
                    format!("起点：{d}，点击结束日期").into()
                } else {
                    format!("Start: {d} · pick end date").into()
                }
            }
            None => t.tr("Pick a start and end date", "依次点击起止日期").into(),
        };

        let footer = row()
            .justify_between()
            .items_center()
            .gap(px(8.0))
            .pt(px(6.0))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(hint),
            )
            .when_some(draft, |el, single_ms| {
                el.child(
                    action_btn(
                        "live-usg-cal-single",
                        None,
                        t.tr("Only this day", "仅看当天"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_usage.range = LiveRange::Custom;
                        this.live_usage.custom_from_ms = Some(single_ms);
                        this.live_usage.custom_to_ms = Some(single_ms);
                        this.live_usage.custom_draft_from_ms = None;
                        this.live_usage.picker = None;
                        this.live_usage.selected_day_ms = None;
                        this.live_usage.breakdown_expanded = false;
                        this.request_live_usage(false, cx);
                    })),
                )
            });

        let panel = col()
            .id("live-usg-date-picker")
            .occlude()
            .w(px(252.0))
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.live_usage.picker = None;
                this.live_usage.custom_draft_from_ms = None;
                cx.notify();
            }))
            .child(preset_row)
            .child(nav_bar)
            .child(weekday_row)
            .child(grid)
            .child(footer);

        gpui::deferred(
            gpui::anchored()
                .position(at + gpui::point(px(-140.0), px(14.0)))
                .anchor(gpui::Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.0))
                .child(panel),
        )
        .with_priority(100)
        .into_any_element()
    }

    fn render_live_top_bar(
        &self,
        snapshot: &UsageSnapshot,
        status: &UsageStatus,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let from_computer = status.from_computer;
        let scope = self.live_usage.scope;
        let view = self.live_usage.view;
        let loading = self.live_usage.is_loading();
        let syncing = self.live_usage.is_syncing() || status.scanning.is_some();
        let refreshing_quotas = self.live_usage.is_refreshing_quotas();
        let agent_flt = self.live_usage.agent_filter.as_deref();

        let mut top_right = row().flex_wrap().gap(px(8.0));
        if view == LiveUsageView::Usage {
            if snapshot.summary.agents.len() > 1 || agent_flt.is_some() {
                let agent_label: SharedString = match agent_flt {
                    Some(a) => display_agent_name(a, &snapshot.agent_names).into(),
                    None => t.tr("All agents", "全部智能体").into(),
                };
                top_right = top_right.child(
                    picker_btn("live-usg-pick-agent", "FilterIcon", agent_label, t).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.toggle_usage_picker(UsagePicker::Agent, window, cx)
                        }),
                    ),
                );
            }
            if from_computer {
                let source_label = match scope {
                    LiveScope::Computer => t.tr("Logs + Kettu", "日志 + Kettu"),
                    LiveScope::Kettu => t.tr("Kettu only", "仅 Kettu"),
                };
                top_right = top_right.child(
                    picker_btn(
                        "live-usg-pick-source",
                        "DatabaseIcon",
                        source_label.into(),
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_usage_picker(UsagePicker::Source, window, cx)
                    })),
                );
            }
        }

        let sync_tip: SharedString = if view == LiveUsageView::Quota {
            if refreshing_quotas {
                t.tr("Reading plan quotas…", "正在读取套餐额度…").into()
            } else {
                t.tr("Refresh all quotas", "刷新全部额度").into()
            }
        } else if syncing {
            t.tr("Reading logs…", "正在读取日志…").into()
        } else if let Some(synced) = status.latest_synced_at {
            let ago = format_relative_ago(synced, now, t);
            if t.zh {
                format!("立即同步 · {ago}同步").into()
            } else {
                format!("Sync now · Synced {ago}").into()
            }
        } else if from_computer {
            t.tr("Sync now", "立即同步").into()
        } else {
            t.tr("Refresh", "刷新").into()
        };
        if view == LiveUsageView::Usage {
            top_right = top_right.child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(4.0))
                    .bg(t.c("border-strong")),
            );
        }
        top_right = top_right.child(
            row()
                .id("live-usg-refresh")
                .size(px(28.0))
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .tooltip(move |w, cx| Tooltip::new(sync_tip.clone()).build(w, cx))
                .child(icon(
                    "RefreshIcon",
                    15.0,
                    if syncing || refreshing_quotas {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    },
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.live_usage.view == LiveUsageView::Quota {
                        if !this.live_usage.is_refreshing_quotas() {
                            this.refresh_live_plan_limits(None, cx);
                            this.refresh_live_external_quotas(None, true, cx);
                        }
                    } else if !this.live_usage.is_loading() {
                        this.request_live_usage(true, cx);
                    }
                })),
        );

        let busy_label = if view == LiveUsageView::Quota {
            refreshing_quotas.then_some(t.tr("Reading quotas…", "正在读取额度…"))
        } else if syncing {
            Some(t.tr("Reading logs…", "正在读取日志…"))
        } else if loading {
            Some(t.tr("Updating…", "更新中…"))
        } else {
            None
        };

        row()
            .flex_wrap()
            .justify_between()
            .min_h(px(46.0))
            .gap(px(12.0))
            .child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Usage", "用量")),
                    )
                    .when_some(busy_label, |el, lbl| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(lbl),
                        )
                    }),
            )
            .child(top_right)
    }

    fn render_live_usage_toolbar(
        &self,
        snapshot: &UsageSnapshot,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let range = self.live_usage.range;
        let metric = self.live_usage.metric;
        let scope = self.live_usage.scope;
        let agent_flt = self.live_usage.agent_filter.as_deref();
        let model_flt = self.live_usage.model_filter.as_deref();
        let proj_flt = self.live_usage.project_filter.as_deref();

        let req_label = if scope == LiveScope::Kettu {
            t.tr("Turns", "轮数")
        } else {
            t.tr("Requests", "请求数")
        };
        let metric_seg = seg_track(t)
            .child(
                seg_btn(
                    "live-usg-met-tok",
                    t.tr("Tokens", "Token"),
                    None,
                    metric == LiveMetric::Tokens,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_usage.metric = LiveMetric::Tokens;
                    cx.notify();
                })),
            )
            .child(
                seg_btn(
                    "live-usg-met-req",
                    req_label,
                    None,
                    metric == LiveMetric::Requests,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_usage.metric = LiveMetric::Requests;
                    cx.notify();
                })),
            )
            .child(
                seg_btn(
                    "live-usg-met-cost",
                    t.tr("Cost", "费用"),
                    None,
                    metric == LiveMetric::Cost,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_usage.metric = LiveMetric::Cost;
                    cx.notify();
                })),
            );

        let mut range_seg = seg_track(t);
        for (r_i, r) in LiveRange::ALL.into_iter().enumerate() {
            range_seg = range_seg.child(
                seg_btn(("live-usg-rng", r_i), r.label(t), None, range == r, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if this.live_usage.range != r {
                            this.live_usage.range = r;
                            this.live_usage.selected_day_ms = None;
                            this.live_usage.breakdown_expanded = false;
                            this.request_live_usage(false, cx);
                        }
                    }),
                ),
            );
        }

        let custom_label: SharedString = match (
            range == LiveRange::Custom,
            self.live_usage.custom_from_ms,
            self.live_usage.custom_to_ms,
        ) {
            (true, Some(from), Some(to)) => format_custom_range_label(from, to, t).into(),
            _ => LiveRange::Custom.label(t).into(),
        };
        let custom_btn = row()
            .id("live-usg-rng-custom")
            .h(px(28.0))
            .px(px(9.0))
            .gap(px(5.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if range == LiveRange::Custom {
                t.c("accent")
            } else {
                t.c("segment-track-border")
            })
            .bg(if range == LiveRange::Custom {
                t.c("bg-surface")
            } else {
                t.c("segment-track")
            })
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .text_size(px(12.0))
            .font_weight(if range == LiveRange::Custom {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if range == LiveRange::Custom {
                t.c("text-primary")
            } else {
                t.c("text-secondary")
            })
            .child(icon("Calendar03Icon", 13.0, t.c("text-secondary")))
            .child(custom_label)
            .on_click(cx.listener(|this, _, window, cx| {
                this.live_usage.custom_draft_from_ms = None;
                let anchor_ms = this.live_usage.custom_to_ms.unwrap_or_else(now_ms);
                let (y, m, _) = local_date_parts(anchor_ms);
                this.live_usage.custom_calendar_ym = Some((y, m));
                this.toggle_usage_picker(UsagePicker::DateRange, window, cx);
            }));

        let toolbar = row()
            .flex_wrap()
            .justify_between()
            .gap_x(px(12.0))
            .gap_y(px(8.0))
            .pb(px(4.0))
            .child(metric_seg)
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(range_seg)
                    .child(custom_btn),
            );

        let mut wrap = col().child(toolbar);

        if agent_flt.is_some() || model_flt.is_some() || proj_flt.is_some() {
            let mut tags = row().flex_wrap().gap(px(6.0)).pt(px(6.0)).pb(px(4.0));

            if let Some(ag) = agent_flt {
                let name = display_agent_name(ag, &snapshot.agent_names);
                tags = tags.child(
                    drill_tag("live-usg-clr-ag", t.tr("Agent", "智能体"), name, t).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.live_usage.agent_filter = None;
                            cx.notify();
                        }),
                    ),
                );
            }
            if let Some(m) = model_flt {
                let name = if m.is_empty() {
                    t.tr("Unknown model", "未知模型").to_string()
                } else {
                    m.to_string()
                };
                tags = tags.child(
                    drill_tag("live-usg-clr-mod", t.tr("Model", "模型"), name, t).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.live_usage.model_filter = None;
                            this.request_live_usage(false, cx);
                        }),
                    ),
                );
            }
            if let Some(p) = proj_flt {
                let name = if p.is_empty() {
                    t.tr("No project", "无项目").to_string()
                } else {
                    snapshot
                        .summary
                        .projects
                        .iter()
                        .find(|row| row.project.as_deref() == Some(p))
                        .and_then(|row| row.name.clone())
                        .unwrap_or_else(|| p.to_string())
                };
                tags = tags.child(
                    drill_tag("live-usg-clr-proj", t.tr("Project", "项目"), name, t).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.live_usage.project_filter = None;
                            this.request_live_usage(false, cx);
                        }),
                    ),
                );
            }

            wrap = wrap.child(
                tags.child(
                    div()
                        .id("live-usg-clear-all")
                        .h(px(24.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let reload = this.live_usage.model_filter.is_some()
                                || this.live_usage.project_filter.is_some();
                            this.live_usage.agent_filter = None;
                            this.live_usage.model_filter = None;
                            this.live_usage.project_filter = None;
                            if reload {
                                this.request_live_usage(false, cx);
                            } else {
                                cx.notify();
                            }
                        }))
                        .child(t.tr("Clear", "清除")),
                ),
            );
        }

        wrap
    }

    fn render_live_usage_tiles(
        &self,
        figures: Option<&FiguresSummary>,
        cards: &[PlanCard],
        external: &ExternalQuotas,
        narrow: bool,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let view = self.live_usage.view;
        let unit = self.settings.usage_token_unit;
        let scope = self.live_usage.scope;
        let limit_view = if self.settings.usage_show_left {
            LimitView::Left
        } else {
            LimitView::Used
        };

        let usage_num: SharedString = match figures {
            Some(f) if f.total_tokens > 0.0 => {
                format_tokens_unit(f.total_tokens, t.zh, unit).into()
            }
            _ => "0".into(),
        };
        let range_lbl: String = match (
            self.live_usage.range,
            self.live_usage.custom_from_ms,
            self.live_usage.custom_to_ms,
        ) {
            (LiveRange::Custom, Some(from), Some(to)) => format_custom_range_label(from, to, t),
            (other, _, _) => other.label(t).to_owned(),
        };
        let usage_sub: SharedString = if t.zh {
            format!("{range_lbl} Token").into()
        } else {
            format!("tokens · {range_lbl}").into()
        };
        let usage_foot: SharedString = match figures {
            Some(f) if f.total_tokens > 0.0 => {
                let count = if scope == LiveScope::Kettu {
                    f.parts.turns
                } else {
                    f.parts.requests
                };
                let count_txt = if scope == LiveScope::Kettu {
                    if t.zh {
                        format!("{} 轮", format_count_compact(count))
                    } else {
                        format!("{} turns", format_count_compact(count))
                    }
                } else if t.zh {
                    format!("{} 次请求", format_count_compact(count))
                } else {
                    format!("{} requests", format_count_compact(count))
                };
                if let Some(cost) = f.parts.cost.filter(|c| *c > 0.0) {
                    format!("{count_txt} · {}", format_cost(cost)).into()
                } else {
                    count_txt.into()
                }
            }
            _ => t.tr("No recent usage", "最近暂无用量").into(),
        };

        let usage_selected = view == LiveUsageView::Usage;
        let usage_tile = row()
            .id("live-usg-tile-usage")
            .role(gpui::Role::Tab)
            .flex_1()
            .min_w_0()
            .justify_between()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(12.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(if usage_selected {
                t.c("accent")
            } else {
                t.c("border-subtle")
            })
            .bg(if usage_selected {
                t.c("bg-surface")
            } else {
                t.c("usage-well")
            })
            .when(usage_selected, |el| el.shadow(card_shadow(t)))
            .cursor_pointer()
            .hover(|s| {
                s.border_color(if usage_selected {
                    t.c("accent")
                } else {
                    t.c("border-strong")
                })
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if this.live_usage.view != LiveUsageView::Usage {
                    this.live_usage.view = LiveUsageView::Usage;
                    cx.notify();
                }
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("ChartLineData01Icon", 14.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Usage", "用量统计")),
                            )
                            .when(!usage_selected, |el| {
                                el.child(icon("ArrowRight01Icon", 13.0, t.c("text-tertiary")))
                            }),
                    )
                    .child(
                        row()
                            .items_baseline()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .line_height(px(24.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(usage_num),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(usage_sub),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(usage_foot),
                    ),
            );

        // Compute Quota summary across native cards + opted-in/auto-included external cards.
        let valid_native: Vec<&PlanCard> = cards.iter().filter(|c| !c.limits.is_empty()).collect();
        let auto_include_ext = valid_native.is_empty();
        let visible_ext_groups: Vec<&ExternalQuotaGroup> = external
            .groups
            .iter()
            .filter(|g| !g.hidden_because_all_merged)
            .collect();
        let included_ext_cards: Vec<&ExternalQuotaCard> = visible_ext_groups
            .iter()
            .filter(|g| {
                auto_include_ext
                    || self
                        .live_usage
                        .ring_external_sources
                        .contains(&g.source.source_key)
            })
            .flat_map(|g| g.cards.iter().filter(|c| !c.limits.is_empty()))
            .collect();

        let total_accounts = valid_native.len() + included_ext_cards.len();
        let mut reached_count: usize = 0;
        let mut tightest_used: Option<f64> = None;
        let mut worst_level: u8 = 0;
        let mut next_reset: Option<i64> = None;

        let mut scan_limits = |limits: &[PlanLimit]| {
            let mut card_reached = false;
            for lim in limits {
                let expired = lim.resets_at.is_some_and(|r| r <= now);
                let used = if expired {
                    0.0
                } else {
                    lim.used_percent.unwrap_or(0.0).clamp(0.0, 100.0)
                };
                if !expired && (lim.state == "reached" || used.round() >= 100.0) {
                    card_reached = true;
                    worst_level = worst_level.max(2);
                } else if !expired && (lim.state == "warning" || used >= 70.0) {
                    worst_level = worst_level.max(1);
                }
                tightest_used = Some(tightest_used.map_or(used, |cur| cur.max(used)));
                if let Some(r) = lim.resets_at.filter(|r| *r > now) {
                    next_reset = Some(next_reset.map_or(r, |cur| cur.min(r)));
                }
            }
            if card_reached {
                reached_count += 1;
            }
        };
        for card in &valid_native {
            scan_limits(&card.limits);
        }
        for card in &included_ext_cards {
            scan_limits(&card.limits);
        }

        let (quota_num, quota_num_color, quota_sub): (SharedString, Hsla, Option<SharedString>) =
            if total_accounts == 0 {
                (t.tr("None", "暂无").into(), t.c("text-tertiary"), None)
            } else if reached_count > 0 {
                (
                    reached_count.to_string().into(),
                    t.c("danger"),
                    Some(t.tr("reached", "已达上限").into()),
                )
            } else {
                (
                    t.tr("All clear", "额度充足").into(),
                    t.c("text-primary"),
                    tightest_used.map(|u| {
                        let shown = if limit_view == LimitView::Used {
                            u
                        } else {
                            (100.0 - u).max(0.0)
                        };
                        if t.zh {
                            if limit_view == LimitView::Used {
                                format!("最高已用 {:.0}%", shown).into()
                            } else {
                                format!("最低剩余 {:.0}%", shown).into()
                            }
                        } else if limit_view == LimitView::Used {
                            format!("{:.0}% highest used", shown).into()
                        } else {
                            format!("{:.0}% lowest left", shown).into()
                        }
                    }),
                )
            };

        let quota_foot: SharedString = if total_accounts == 0 {
            if !visible_ext_groups.is_empty() {
                if t.zh {
                    format!("{} 个外部来源可查看", visible_ext_groups.len()).into()
                } else {
                    format!("{} external sources", visible_ext_groups.len()).into()
                }
            } else {
                t.tr(
                    "Subscriptions and quota providers",
                    "订阅账号与模型 API 额度",
                )
                .into()
            }
        } else {
            let mut parts: Vec<String> = Vec::new();
            parts.push(if t.zh {
                format!("{total_accounts} 个账号")
            } else if total_accounts == 1 {
                "1 account".into()
            } else {
                format!("{total_accounts} accounts")
            });
            if let Some(r) = next_reset {
                let short = format_reset_short(r, now, t);
                if t.zh {
                    parts.push(format!("{short}后重置"));
                } else {
                    parts.push(format!("resets in {short}"));
                }
            }
            parts.join(" · ").into()
        };

        let quota_ring = tightest_used.map(|u| {
            let share = (u / 100.0).clamp(0.0, 1.0) as f32;
            let shown = if limit_view == LimitView::Used {
                share
            } else {
                1.0 - share
            };
            plan_ring_with_pace(&[(shown, worst_level, None)], 42.0, t)
        });

        let quota_selected = view == LiveUsageView::Quota;
        let quota_tile = row()
            .id("live-usg-tile-quota")
            .role(gpui::Role::Tab)
            .flex_1()
            .min_w_0()
            .justify_between()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(12.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(if quota_selected {
                t.c("accent")
            } else {
                t.c("border-subtle")
            })
            .bg(if quota_selected {
                t.c("bg-surface")
            } else {
                t.c("usage-well")
            })
            .when(quota_selected, |el| el.shadow(card_shadow(t)))
            .cursor_pointer()
            .hover(|s| {
                s.border_color(if quota_selected {
                    t.c("accent")
                } else {
                    t.c("border-strong")
                })
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if this.live_usage.view != LiveUsageView::Quota {
                    this.live_usage.view = LiveUsageView::Quota;
                    this.refresh_live_plan_limits(None, cx);
                    this.refresh_live_external_quotas(None, false, cx);
                    cx.notify();
                }
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("PieChartIcon", 14.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Plan quota", "套餐额度")),
                            )
                            .when(!quota_selected, |el| {
                                el.child(icon("ArrowRight01Icon", 13.0, t.c("text-tertiary")))
                            }),
                    )
                    .child(
                        row()
                            .items_baseline()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .line_height(px(24.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(quota_num_color)
                                    .child(quota_num),
                            )
                            .when_some(quota_sub, |el, sub| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(sub),
                                )
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(quota_foot),
                    ),
            )
            .when_some(quota_ring, |el, ring| el.child(ring));

        if narrow {
            col().gap(px(10.0)).child(usage_tile).child(quota_tile)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(usage_tile)
                .child(quota_tile)
        }
    }

    fn render_live_quota_view(
        &self,
        cards: &[PlanCard],
        external: &ExternalQuotas,
        unreported_agents: &[String],
        width: f32,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let narrow = width <= 640.0;
        let raw_valid_cards: Vec<&PlanCard> =
            cards.iter().filter(|c| !c.limits.is_empty()).collect();
        let valid_cards: Vec<&PlanCard> = sort_plan_cards(
            &raw_valid_cards,
            self.live_usage.quota_sort,
            now,
            &self.live_usage.card_order,
        );
        let sort_mode = self.live_usage.quota_sort;
        let visible_external: Vec<(usize, &ExternalQuotaGroup)> = external
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| !g.hidden_because_all_merged)
            .collect();
        let has_external = !visible_external.is_empty();
        let view = if self.settings.usage_show_left {
            LimitView::Left
        } else {
            LimitView::Used
        };
        let refreshing = self.live_usage.is_refreshing_quotas();

        let latest_read = valid_cards
            .iter()
            .flat_map(|c| c.limits.iter().map(|l| l.observed_at))
            .chain(
                visible_external
                    .iter()
                    .filter_map(|(_, g)| g.source.read_at),
            )
            .filter(|&ts| ts > 0)
            .max();
        let total_shown_cards = valid_cards.len()
            + visible_external
                .iter()
                .map(|(_, g)| g.cards.len())
                .sum::<usize>();
        let mut meta_parts: Vec<String> = Vec::new();
        if total_shown_cards > 0 {
            meta_parts.push(if t.zh {
                format!("{total_shown_cards} 个账号")
            } else if total_shown_cards == 1 {
                "1 account".into()
            } else {
                format!("{total_shown_cards} accounts")
            });
        }
        if let Some(read_at) = latest_read {
            let ago = format_relative_ago(read_at, now, t);
            if t.zh {
                meta_parts.push(format!("{ago}读取"));
            } else {
                meta_parts.push(format!("read {ago}"));
            }
        }
        let count_note: SharedString = meta_parts.join(" · ").into();

        let paced = view == LimitView::Used
            && (valid_cards.iter().any(|c| {
                c.limits
                    .iter()
                    .any(|l| compute_window_pace(l, now).is_some())
            }) || visible_external.iter().any(|(_, g)| {
                g.cards.iter().any(|c| {
                    c.limits
                        .iter()
                        .any(|l| compute_window_pace(l, now).is_some())
                })
            }));

        let toolbar = row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(10.0))
                    .child(
                        seg_track(t)
                            .child(
                                seg_btn(
                                    "live-usg-lim-used",
                                    t.tr("Used", "已用"),
                                    None,
                                    view == LimitView::Used,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_limit_display(false);
                                        this.sync_live_settings(cx);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                seg_btn(
                                    "live-usg-lim-left",
                                    t.tr("Left", "剩余"),
                                    None,
                                    view == LimitView::Left,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.set_limit_display(true);
                                        this.sync_live_settings(cx);
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .when(!valid_cards.is_empty(), |el| {
                        el.child(
                            picker_btn(
                                "live-usg-quota-sort",
                                "FilterIcon",
                                sort_mode.label(t).into(),
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.toggle_usage_picker(UsagePicker::QuotaSort, window, cx)
                                },
                            )),
                        )
                    })
                    .when(paced, |el| {
                        el.child(
                            row()
                                .gap(px(5.0))
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(plan_ring_with_pace(&[(0.25, 0, Some(0.62))], 13.0, t))
                                .child(
                                    t.tr("Darker track: time elapsed", "较深的轨道：已过去的时间"),
                                ),
                        )
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .when(!count_note.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(count_note),
                        )
                    })
                    .child(
                        action_btn(
                            "live-usg-quota-refresh",
                            Some("RefreshIcon"),
                            if refreshing {
                                t.tr("Refreshing…", "刷新中…")
                            } else {
                                t.tr("Refresh quotas", "刷新额度")
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.live_usage.is_refreshing_quotas() {
                                this.refresh_live_plan_limits(None, cx);
                                this.refresh_live_external_quotas(None, true, cx);
                            }
                        })),
                    ),
            );

        if valid_cards.is_empty() && !has_external {
            return col()
                .w_full()
                .gap(px(12.0))
                .child(toolbar)
                .child(
                    col()
                        .w_full()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(20.0))
                        .py(px(28.0))
                        .rounded(px(12.0))
                        .bg(t.c("usage-well"))
                        .child(icon("PieChartIcon", 22.0, t.c("text-tertiary")))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("No plan quotas yet", "还没有套餐额度记录")),
                        )
                        .child(
                            div()
                                .max_w(px(480.0))
                                .text_center()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "Accounts signed in with a subscription and model providers with a quota endpoint appear here.",
                                    "用订阅登录的智能体账号，以及支持额度查询的模型 API 服务商，都会显示在这里。",
                                )),
                        )
                        .child(
                            action_btn(
                                "live-usg-quota-open-providers",
                                Some("PlugSocketIcon"),
                                t.tr("Open Model Providers", "打开模型 API 设置"),
                                false,
                                t,
                            )
                            .mt(px(4.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings.open_section(crate::settings::SectionId::Providers);
                                this.navigate(crate::Page::Settings, window, cx);
                            })),
                        ),
                );
        }

        let mut root = col().w_full().gap(px(14.0)).child(toolbar);

        if !valid_cards.is_empty() {
            let resets = compute_resets_ahead(&valid_cards, now);
            let total_cards = valid_cards.len() + 1;
            let cols: usize = if narrow {
                1
            } else if total_cards <= 2 || width <= 1080.0 {
                2
            } else if total_cards <= 4 {
                total_cards
            } else {
                let empty = |c: usize| (c - (total_cards % c)) % c;
                if empty(3) < empty(4) { 3 } else { 4 }
            };
            let fold = (cols * 2).saturating_sub(1).max(1);
            let expanded = self.live_usage.plan_limits_expanded;
            let hidden_count = valid_cards.len().saturating_sub(fold);
            let shown_cards: Vec<&PlanCard> = if expanded || hidden_count == 0 {
                valid_cards.clone()
            } else {
                valid_cards.iter().take(fold).copied().collect()
            };

            let all_visible_keys: Vec<String> = valid_cards
                .iter()
                .map(|c| c.card_key().to_owned())
                .collect();
            let reorderable = sort_mode == QuotaSortMode::Custom && all_visible_keys.len() > 1;
            let mut grid = div().grid().grid_cols(cols as u16).gap(px(12.0));
            for (card_idx, card) in shown_cards.into_iter().enumerate() {
                let prov = self.live_usage.card_provenance(card.card_key());
                let reorder_controls = reorderable.then(|| {
                    let keys_prev = all_visible_keys.clone();
                    let keys_next = all_visible_keys.clone();
                    let can_prev = card_idx > 0;
                    let can_next = card_idx + 1 < all_visible_keys.len();
                    row()
                        .ml_auto()
                        .flex_none()
                        .gap(px(2.0))
                        .child(
                            row()
                                .id(("live-usg-card-prev", card_idx))
                                .size(px(20.0))
                                .justify_center()
                                .rounded(px(5.0))
                                .opacity(if can_prev { 1.0 } else { 0.3 })
                                .when(can_prev, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.live_usage.card_order = reorder_card_keys(
                                                &keys_prev,
                                                &this.live_usage.card_order,
                                                card_idx,
                                                card_idx - 1,
                                            );
                                            this.save_live_quota_prefs(cx);
                                            cx.notify();
                                        }))
                                })
                                .child(icon("ArrowLeft01Icon", 11.0, t.c("text-secondary"))),
                        )
                        .child(
                            row()
                                .id(("live-usg-card-next", card_idx))
                                .size(px(20.0))
                                .justify_center()
                                .rounded(px(5.0))
                                .opacity(if can_next { 1.0 } else { 0.3 })
                                .when(can_next, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.live_usage.card_order = reorder_card_keys(
                                                &keys_next,
                                                &this.live_usage.card_order,
                                                card_idx,
                                                card_idx + 1,
                                            );
                                            this.save_live_quota_prefs(cx);
                                            cx.notify();
                                        }))
                                })
                                .child(icon("ArrowRight01Icon", 11.0, t.c("text-secondary"))),
                        )
                });
                grid = grid.child(render_live_plan_card(
                    card_idx,
                    card,
                    prov,
                    reorder_controls,
                    view,
                    now,
                    t,
                ));
            }
            grid = grid.child(render_resets_ahead_card(&resets, view, now, t));

            let mut native_sec = col().w_full().gap(px(8.0));
            if has_external {
                native_sec = native_sec.child(
                    row()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("fill-ink"))
                                .child(t.tr("Subscriptions", "智能体订阅")),
                        )
                        .child(pill_badge(
                            valid_cards.len().to_string(),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        )),
                );
            }
            native_sec = native_sec.child(grid);
            if hidden_count > 0 {
                let toggle_label: SharedString = if expanded {
                    t.tr("Show fewer", "收起").into()
                } else if t.zh {
                    format!("再显示 {hidden_count} 个").into()
                } else {
                    format!("Show {hidden_count} more").into()
                };
                native_sec = native_sec.child(
                    row()
                        .id("live-usg-lim-more")
                        .h(px(28.0))
                        .px(px(10.0))
                        .gap(px(6.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(toggle_label)
                        .child(icon("ArrowDown01Icon", 13.0, t.c("text-tertiary")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_usage.plan_limits_expanded =
                                !this.live_usage.plan_limits_expanded;
                            cx.notify();
                        })),
                );
            }
            root = root.child(native_sec);
        }

        let auto_in_ring = valid_cards.is_empty();
        for (group_idx, group) in visible_external {
            root = root.child(self.render_external_quota_section(
                group_idx,
                group,
                auto_in_ring,
                view,
                width,
                now,
                cx,
            ));
        }

        let agent_names = self.live_usage.snapshot.as_ref().map(|s| &s.agent_names);
        let mut footer_parts: Vec<String> = Vec::new();
        if !unreported_agents.is_empty() {
            let names: Vec<String> = unreported_agents
                .iter()
                .map(|id| match agent_names {
                    Some(map) => display_agent_name(id, map),
                    None => id.clone(),
                })
                .collect();
            let joined = names.join(if t.zh { "、" } else { ", " });
            footer_parts.push(if t.zh {
                format!("{joined} 不提供套餐额度。")
            } else {
                format!("{joined} doesn’t report plan limits.")
            });
        }
        if external.hidden_merged_count > 0 {
            footer_parts.push(if t.zh {
                format!(
                    "已自动合并并隐藏 {} 个完全重复的外部来源（共合并 {} 个账号）。",
                    external.hidden_merged_count, external.total_merged_count
                )
            } else {
                format!(
                    "{} duplicate external sources hidden after merging {} accounts into matching cards.",
                    external.hidden_merged_count, external.total_merged_count
                )
            });
        } else if external.total_merged_count > 0 {
            footer_parts.push(if t.zh {
                format!(
                    "已将 {} 个重复外部账号合并到对应卡片中。",
                    external.total_merged_count
                )
            } else {
                format!(
                    "Merged {} matching external accounts into existing cards.",
                    external.total_merged_count
                )
            });
        }
        if !footer_parts.is_empty() {
            root = root.child(
                row()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("InformationCircleIcon", 13.0, t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .child(footer_parts.join(" ")),
                    ),
            );
        }

        root
    }

    #[allow(clippy::too_many_arguments)]
    fn render_external_quota_section(
        &self,
        group_idx: usize,
        group: &ExternalQuotaGroup,
        auto_in_ring: bool,
        view: LimitView,
        width: f32,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let source = &group.source;
        let is_plugin = source.kind == "plugin";
        let collapsed = self
            .live_usage
            .collapsed_external_sources
            .contains(&source.source_key);
        let in_ring = auto_in_ring
            || self
                .live_usage
                .ring_external_sources
                .contains(&source.source_key);
        let source_key_toggle = source.source_key.clone();
        let source_key_ring = source.source_key.clone();
        let source_key_refresh = source.source_key.clone();
        let source_key_retry = source.source_key.clone();
        let provider_id_manage = source.provider_id.clone();
        let provider_id_setup = source.provider_id.clone();

        let kind_label = if is_plugin {
            t.tr("Plugin", "插件")
        } else {
            t.tr("Provider", "模型 API")
        };
        let merged_note: Option<SharedString> = (group.merged_count > 0).then(|| {
            if t.zh {
                format!("已合并 {} 个重复", group.merged_count).into()
            } else {
                format!("{} merged", group.merged_count).into()
            }
        });
        let read_note: Option<SharedString> = source.read_at.filter(|&ts| ts > 0).map(|ts| {
            let ago = format_relative_ago(ts, now, t);
            if t.zh {
                format!("{ago}读取").into()
            } else {
                format!("read {ago}").into()
            }
        });

        let header = row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .id(("live-usg-ext-toggle", group_idx))
                    .flex_wrap()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this
                            .live_usage
                            .collapsed_external_sources
                            .remove(&source_key_toggle)
                        {
                            this.live_usage
                                .collapsed_external_sources
                                .insert(source_key_toggle.clone());
                        }
                        this.save_live_quota_prefs(cx);
                        cx.notify();
                    }))
                    .child(icon(
                        if collapsed {
                            "ArrowRight01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        13.0,
                        t.c("text-tertiary"),
                    ))
                    .child(icon(
                        if is_plugin {
                            "PlugSocketIcon"
                        } else {
                            "DatabaseIcon"
                        },
                        14.0,
                        t.c("text-secondary"),
                    ))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(source.title.clone()),
                    )
                    .child(pill_badge(
                        kind_label,
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                    .when(!group.cards.is_empty(), |el| {
                        el.child(pill_badge(
                            group.cards.len().to_string(),
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ))
                    })
                    .when_some(merged_note, |el, note| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(note),
                        )
                    })
                    .when_some(read_note, |el, note| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(note),
                        )
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(if auto_in_ring {
                        div()
                            .px(px(6.0))
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Included in summary", "已计入概览"))
                            .into_any_element()
                    } else {
                        row()
                            .id(("live-usg-ext-ring", group_idx))
                            .h(px(24.0))
                            .px(px(8.0))
                            .gap(px(5.0))
                            .rounded(px(999.0))
                            .border_1()
                            .border_color(if in_ring {
                                t.c("accent")
                            } else {
                                t.c("border-subtle")
                            })
                            .bg(if in_ring {
                                t.c("bg-selected")
                            } else {
                                t.c("bg-surface")
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(11.5))
                            .text_color(if in_ring {
                                t.c("text-primary")
                            } else {
                                t.c("text-secondary")
                            })
                            .when(in_ring, |el| {
                                el.child(icon("Tick02Icon", 12.0, t.c("control-on")))
                            })
                            .child(t.tr("In summary", "计入概览"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this
                                    .live_usage
                                    .ring_external_sources
                                    .remove(&source_key_ring)
                                {
                                    this.live_usage
                                        .ring_external_sources
                                        .insert(source_key_ring.clone());
                                }
                                this.save_live_quota_prefs(cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .child(
                        action_btn(
                            ("live-usg-ext-refresh", group_idx),
                            Some("RefreshIcon"),
                            t.tr("Refresh", "刷新"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_live_external_quotas(Some(&source_key_refresh), true, cx);
                        })),
                    )
                    .child(
                        action_btn(
                            ("live-usg-ext-manage", group_idx),
                            None,
                            t.tr("Manage", "管理"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.settings
                                    .open_section(crate::settings::SectionId::Providers);
                                if let Some(pid) = provider_id_manage.clone() {
                                    this.select_live_provider(pid, cx);
                                }
                                this.navigate(crate::Page::Settings, window, cx);
                            },
                        )),
                    ),
            );

        let mut sec = col().w_full().gap(px(8.0)).child(header);
        if collapsed {
            return sec;
        }

        if !group.cards.is_empty() {
            let narrow = width <= 640.0;
            let cols: usize = if narrow {
                1
            } else if group.cards.len() <= 2 || width <= 1080.0 {
                2
            } else {
                3
            };
            let mut grid = div().grid().grid_cols(cols as u16).gap(px(12.0));
            for (card_idx, card) in group.cards.iter().enumerate() {
                grid = grid.child(render_external_quota_card(
                    group_idx * 1000 + card_idx,
                    card,
                    view,
                    now,
                    t,
                ));
            }
            sec = sec.child(grid);
        }

        if source.state == "error" || source.has_error {
            sec = sec.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("Alert02Icon", 14.0, t.c("danger")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Could not read quota from this source.",
                                        "无法从该来源读取额度数据。",
                                    )),
                            ),
                    )
                    .child(
                        action_btn(
                            ("live-usg-ext-retry", group_idx),
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_live_external_quotas(Some(&source_key_retry), true, cx);
                        })),
                    ),
            );
        } else if group.cards.is_empty() && source.state == "needs_setup" {
            sec = sec.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(t.c("usage-well"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("InformationCircleIcon", 14.0, t.c("text-tertiary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Finish configuring this source to read its quota.",
                                        "完成该来源的配置后即可读取额度。",
                                    )),
                            ),
                    )
                    .child(
                        action_btn(
                            ("live-usg-ext-configure", group_idx),
                            None,
                            t.tr("Configure", "去配置"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.settings
                                    .open_section(crate::settings::SectionId::Providers);
                                if let Some(pid) = provider_id_setup.clone() {
                                    this.select_live_provider(pid, cx);
                                }
                                this.navigate(crate::Page::Settings, window, cx);
                            },
                        )),
                    ),
            );
        } else if group.cards.is_empty() && source.state == "reading" {
            sec = sec.child(
                row()
                    .w_full()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(t.c("usage-well"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("RefreshIcon", 13.0, t.c("text-tertiary")))
                    .child(t.tr("Reading quota…", "正在读取额度…")),
            );
        } else if group.cards.is_empty() && source.state == "ready" {
            sec = sec.child(
                row()
                    .w_full()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(t.c("usage-well"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("InformationCircleIcon", 13.0, t.c("text-tertiary")))
                    .child(t.tr(
                        "No quota cards reported by this source.",
                        "该来源当前没有返回额度卡片。",
                    )),
            );
        }

        sec
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_trend_card(
        &self,
        snapshot: &UsageSnapshot,
        unit: TrendUnit,
        bars: &[TrendBucket],
        avg: f64,
        metric: LiveMetric,
        scope: LiveScope,
        token_unit: TokenUnit,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title = match (metric, metric.is_turns(scope), unit) {
            (LiveMetric::Tokens, _, TrendUnit::Hour) => t.tr("Tokens per hour", "每小时用量"),
            (LiveMetric::Tokens, _, TrendUnit::Day) => t.tr("Tokens per day", "每日用量"),
            (LiveMetric::Tokens, _, TrendUnit::Week) => t.tr("Tokens per week", "每周用量"),
            (LiveMetric::Tokens, _, TrendUnit::Month) => t.tr("Tokens per month", "每月用量"),
            (LiveMetric::Requests, true, TrendUnit::Hour) => t.tr("Turns per hour", "每小时轮数"),
            (LiveMetric::Requests, true, TrendUnit::Day) => t.tr("Turns per day", "每日轮数"),
            (LiveMetric::Requests, true, TrendUnit::Week) => t.tr("Turns per week", "每周轮数"),
            (LiveMetric::Requests, true, TrendUnit::Month) => t.tr("Turns per month", "每月轮数"),
            (LiveMetric::Requests, false, TrendUnit::Hour) => {
                t.tr("Requests per hour", "每小时请求数")
            }
            (LiveMetric::Requests, false, TrendUnit::Day) => t.tr("Requests per day", "每日请求数"),
            (LiveMetric::Requests, false, TrendUnit::Week) => {
                t.tr("Requests per week", "每周请求数")
            }
            (LiveMetric::Requests, false, TrendUnit::Month) => {
                t.tr("Requests per month", "每月请求数")
            }
            (LiveMetric::Cost, _, TrendUnit::Hour) => t.tr("Cost per hour", "每小时费用"),
            (LiveMetric::Cost, _, TrendUnit::Day) => t.tr("Cost per day", "每日费用"),
            (LiveMetric::Cost, _, TrendUnit::Week) => t.tr("Cost per week", "每周费用"),
            (LiveMetric::Cost, _, TrendUnit::Month) => t.tr("Cost per month", "每月费用"),
        };

        let active_agents: Vec<String> = snapshot
            .summary
            .agents
            .iter()
            .filter(|id| {
                bars.iter()
                    .any(|b| !b.future && b.by_agent.get(*id).copied().unwrap_or(0.0) > 0.0)
            })
            .cloned()
            .collect();
        let shown_agents: Vec<String> = {
            let kept: Vec<String> = active_agents
                .iter()
                .filter(|id| !self.live_usage.hidden_trend_agents.contains(*id))
                .cloned()
                .collect();
            if kept.is_empty() {
                active_agents.clone()
            } else {
                kept
            }
        };
        let multi_series = active_agents.len() > 1;

        let legend = row().flex_wrap().gap_x(px(10.0)).gap_y(px(2.0)).children(
            active_agents.iter().enumerate().map(|(leg_i, agent_id)| {
                let id_owned = agent_id.clone();
                let all_active = active_agents.clone();
                let color = agent_series_color(agent_id, &snapshot.summary.agents, t);
                let lbl = display_agent_name(agent_id, &snapshot.agent_names);
                let total: f64 = bars
                    .iter()
                    .filter(|b| !b.future)
                    .map(|b| b.by_agent.get(agent_id).copied().unwrap_or(0.0))
                    .sum();
                let on = shown_agents.contains(agent_id);
                row()
                    .id(("live-usg-trd-leg", leg_i))
                    .h(px(22.0))
                    .px(px(4.0))
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .when(multi_series, |el| {
                        el.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                    })
                    .opacity(if on { 1.0 } else { 0.4 })
                    .when(multi_series, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pos) = this
                                .live_usage
                                .hidden_trend_agents
                                .iter()
                                .position(|x| x == &id_owned)
                            {
                                this.live_usage.hidden_trend_agents.remove(pos);
                            } else {
                                let remaining = all_active
                                    .iter()
                                    .filter(|a| {
                                        *a != &id_owned
                                            && !this.live_usage.hidden_trend_agents.contains(*a)
                                    })
                                    .count();
                                if remaining > 0 {
                                    this.live_usage.hidden_trend_agents.push(id_owned.clone());
                                }
                            }
                            cx.notify();
                        }))
                    })
                    .child(div().size(px(8.0)).rounded(px(2.5)).bg(color))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(lbl),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(format_metric(total, metric, t.zh, token_unit)),
                    )
            }),
        );

        let has_hour_avg = unit == TrendUnit::Hour && bars.iter().any(|b| b.hour_avg.is_some());
        let max_bar = bars
            .iter()
            .filter(|b| !b.future)
            .map(|b| b.total)
            .fold(0.0_f64, f64::max);
        let max_avg = if has_hour_avg {
            bars.iter()
                .filter_map(|b| b.hour_avg)
                .fold(0.0_f64, f64::max)
        } else {
            avg
        };
        let empty = bars.iter().all(|b| b.future || b.total <= 0.0);
        let max_val = max_bar.max(max_avg);
        let body = if bars.is_empty() || empty {
            let empty_msg = if metric == LiveMetric::Cost {
                t.tr("No cost in this range.", "这段时间没有费用。")
            } else {
                t.tr("No usage in this range.", "这段时间没有用量。")
            };
            row()
                .flex_1()
                .min_h(px(200.0))
                .justify_center()
                .text_size(px(13.0))
                .text_color(t.c("text-tertiary"))
                .child(empty_msg)
        } else {
            render_trend_plot(
                snapshot,
                bars,
                &shown_agents,
                max_val,
                avg,
                has_hour_avg,
                metric,
                unit,
                token_unit,
                now,
                t,
            )
        };

        let avg_label: Option<SharedString> = (!empty).then(|| {
            if has_hour_avg {
                t.tr("30d avg", "30 天平均").into()
            } else if avg > 0.0 {
                let val = format_metric(avg, metric, t.zh, token_unit);
                let kind = match unit {
                    TrendUnit::Hour => t.tr("Hourly avg", "时均"),
                    TrendUnit::Day => t.tr("Daily avg", "日均"),
                    TrendUnit::Week => t.tr("Weekly avg", "周均"),
                    TrendUnit::Month => t.tr("Monthly avg", "月均"),
                };
                format!("{kind} {val}").into()
            } else {
                String::new().into()
            }
        });

        well(t)
            .min_h(px(316.0))
            .h_full()
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(14.0))
                    .py(px(9.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(22.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(title),
                    )
                    .child(
                        legend.when_some(avg_label.filter(|s| !s.is_empty()), |el, lbl| {
                            el.child(
                                row()
                                    .h(px(22.0))
                                    .gap(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(dash_key(t))
                                    .child(lbl),
                            )
                        }),
                    ),
            )
            .child(body)
            .when_some(
                trend_footer(bars, avg, has_hour_avg, metric, unit, token_unit, t),
                |el, f| el.child(f),
            )
    }

    fn render_live_breakdown_card(
        &self,
        snapshot: &UsageSnapshot,
        figures: &FiguresSummary,
        metric: LiveMetric,
        scope: LiveScope,
        token_unit: TokenUnit,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let agent_flt = self.live_usage.agent_filter.as_deref();
        let raw_dim = self.pages.usage.breakdown_dim;
        let dim = if agent_flt.is_some() && raw_dim == BreakdownDim::Agent {
            BreakdownDim::Model
        } else {
            raw_dim
        };
        let live_dim = match dim {
            BreakdownDim::Model => LiveBreakdownDim::Model,
            BreakdownDim::Project => LiveBreakdownDim::Project,
            BreakdownDim::Agent => LiveBreakdownDim::Agent,
            BreakdownDim::TokenType => LiveBreakdownDim::TokenType,
        };
        let bd = compute_breakdown(snapshot, figures, live_dim, agent_flt, metric, scope, t);
        let expanded = self.live_usage.breakdown_expanded && bd.can_expand;

        let mut tabs = seg_track(t)
            .child(
                seg_btn(
                    "live-usg-bd-mod",
                    t.tr("Model", "模型"),
                    None,
                    dim == BreakdownDim::Model,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.breakdown_dim = BreakdownDim::Model;
                    this.live_usage.breakdown_expanded = false;
                    cx.notify();
                })),
            )
            .child(
                seg_btn(
                    "live-usg-bd-proj",
                    t.tr("Project", "项目"),
                    None,
                    dim == BreakdownDim::Project,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.breakdown_dim = BreakdownDim::Project;
                    this.live_usage.breakdown_expanded = false;
                    cx.notify();
                })),
            );
        if agent_flt.is_none() {
            tabs = tabs.child(
                seg_btn(
                    "live-usg-bd-ag",
                    t.tr("Agent", "智能体"),
                    None,
                    dim == BreakdownDim::Agent,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.breakdown_dim = BreakdownDim::Agent;
                    this.live_usage.breakdown_expanded = false;
                    cx.notify();
                })),
            );
        }
        tabs = tabs.child(
            seg_btn(
                "live-usg-bd-type",
                t.tr("Type", "类型"),
                None,
                dim == BreakdownDim::TokenType,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.usage.breakdown_dim = BreakdownDim::TokenType;
                this.live_usage.breakdown_expanded = false;
                cx.notify();
            })),
        );

        let slice_color = |i: usize, s: &crate::usage_live::BreakdownSlice| -> Hsla {
            if dim == BreakdownDim::Agent && s.drillable {
                agent_series_color(&s.key, &snapshot.summary.agents, t)
            } else if dim == BreakdownDim::TokenType {
                match s.key.as_str() {
                    "cacheRead" => t.c("part-cache-read"),
                    "cacheWrite" => t.c("part-cache-write"),
                    "input" => t.c("part-input"),
                    "output" => t.c("part-output"),
                    "reasoning" => t.c("part-reasoning"),
                    _ => series_color(i, t),
                }
            } else if s.in_rest {
                t.c("usage-ghost")
            } else {
                series_color(i, t)
            }
        };

        let body = if dim == BreakdownDim::TokenType && metric == LiveMetric::Requests {
            let msg = if scope == LiveScope::Kettu {
                t.tr(
                    "Turns don’t split by token type. Switch the metric to Tokens or Cost.",
                    "轮数不按 token 类型拆分。把统计指标切换到 Token 或费用即可查看。",
                )
            } else {
                t.tr(
                    "Requests don’t split by token type. Switch the metric to Tokens or Cost.",
                    "请求数不按 token 类型拆分。把统计指标切换到 Token 或费用即可查看。",
                )
            };
            row()
                .h(px(140.0))
                .justify_center()
                .px(px(12.0))
                .text_center()
                .whitespace_normal()
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(t.c("text-tertiary"))
                .child(msg)
        } else if bd.donut_slices.is_empty() {
            row()
                .h(px(140.0))
                .justify_center()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(
                    if metric == LiveMetric::Cost && figures.total_tokens > 0.0 {
                        t.tr("No cost in this range.", "这段时间没有费用。")
                    } else {
                        t.tr("No usage in this range.", "这段时间没有用量。")
                    },
                )
        } else {
            let arc_data: Vec<(f32, Hsla)> = bd
                .donut_slices
                .iter()
                .enumerate()
                .map(|(i, s)| (s.share as f32, slice_color(i, s)))
                .collect();
            let donut = div().flex_none().size(px(92.0)).child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, _, window, _| {
                        let center = point(
                            px(px_val(bounds.origin.x) + px_val(bounds.size.width) * 0.5),
                            px(px_val(bounds.origin.y) + px_val(bounds.size.height) * 0.5),
                        );
                        let radius = 39.5;
                        let mut cursor = -FRAC_PI_2;
                        let gap = if arc_data.len() > 1 {
                            1.5 / radius
                        } else {
                            0.0
                        };
                        for &(share, color) in &arc_data {
                            let sweep = (TAU * share - gap).max(0.01);
                            if let Some(path) =
                                stroke_arc_path(center, radius, cursor, sweep, 13.0, LineCap::Butt)
                            {
                                window.paint_path(path, color);
                            }
                            cursor += TAU * share;
                        }
                    },
                )
                .size_full(),
            );

            let visible_slices = if expanded {
                &bd.all_slices
            } else {
                &bd.donut_slices
            };
            let show_side = dim != BreakdownDim::TokenType;
            let header_row =
                row()
                    .h(px(22.0))
                    .px(px(6.0))
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(div().flex_1().min_w_0().child(match dim {
                        BreakdownDim::Model => t.tr("Model", "模型"),
                        BreakdownDim::Project => t.tr("Project", "项目"),
                        BreakdownDim::Agent => t.tr("Agent", "智能体"),
                        BreakdownDim::TokenType => t.tr("Type", "类型"),
                    }))
                    .child(div().w(px(58.0)).text_right().child(match metric {
                        _ if dim == BreakdownDim::TokenType => t.tr("Tokens", "Token"),
                        LiveMetric::Tokens => t.tr("Tokens", "Token"),
                        LiveMetric::Requests if scope == LiveScope::Kettu => t.tr("Turns", "轮数"),
                        LiveMetric::Requests => t.tr("Requests", "请求数"),
                        LiveMetric::Cost => t.tr("Cost", "费用"),
                    }))
                    .when(show_side, |el| {
                        el.child(div().w(px(54.0)).text_right().child(
                            if metric == LiveMetric::Cost {
                                t.tr("Tokens", "Token")
                            } else {
                                t.tr("Cost", "费用")
                            },
                        ))
                    })
                    .child(div().w(px(34.0)).text_right().child(t.tr("Share", "占比")));

            let mut rows_col = col();
            for (i, slice) in visible_slices.iter().enumerate() {
                let color = slice_color(i, slice);
                let val_str = if !slice.priced {
                    t.tr("No price", "无价格").to_string()
                } else if dim == BreakdownDim::TokenType {
                    format_tokens_unit(slice.value, t.zh, token_unit)
                } else {
                    format_metric(slice.value, metric, t.zh, token_unit)
                };
                let side_str = match slice.side_value {
                    None => t.tr("No price", "无价格").to_string(),
                    Some(v) if metric == LiveMetric::Cost => {
                        format_tokens_unit(v, t.zh, token_unit)
                    }
                    Some(v) => format_cost(v),
                };
                let is_rest_row = slice.key == "__rest__";
                let key_owned = slice.key.clone();
                let drillable = slice.drillable;
                let selected = match dim {
                    BreakdownDim::Model => {
                        self.live_usage.model_filter.as_deref() == Some(slice.key.as_str())
                    }
                    BreakdownDim::Project => {
                        self.live_usage.project_filter.as_deref() == Some(slice.key.as_str())
                    }
                    BreakdownDim::Agent => {
                        self.live_usage.agent_filter.as_deref() == Some(slice.key.as_str())
                    }
                    BreakdownDim::TokenType => false,
                };
                let share_pct = if slice.share > 0.0 && slice.share < 0.01 {
                    "<1%".to_string()
                } else {
                    format!("{:.0}%", slice.share * 100.0)
                };
                rows_col = rows_col.child(
                    row()
                        .id(("live-usg-bd-row", i))
                        .h(px(26.0))
                        .px(px(6.0))
                        .gap(px(6.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .rounded(px(5.0))
                        .when(selected, |el| el.bg(t.c("bg-selected")))
                        .when(drillable || is_rest_row, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if is_rest_row {
                                        this.live_usage.breakdown_expanded = true;
                                        cx.notify();
                                        return;
                                    }
                                    match dim {
                                        BreakdownDim::Model => {
                                            this.live_usage.model_filter =
                                                if this.live_usage.model_filter.as_deref()
                                                    == Some(key_owned.as_str())
                                                {
                                                    None
                                                } else {
                                                    Some(key_owned.clone())
                                                };
                                            this.request_live_usage(false, cx);
                                        }
                                        BreakdownDim::Project => {
                                            this.live_usage.project_filter =
                                                if this.live_usage.project_filter.as_deref()
                                                    == Some(key_owned.as_str())
                                                {
                                                    None
                                                } else {
                                                    Some(key_owned.clone())
                                                };
                                            this.request_live_usage(false, cx);
                                        }
                                        BreakdownDim::Agent => {
                                            this.live_usage.agent_filter =
                                                if this.live_usage.agent_filter.as_deref()
                                                    == Some(key_owned.as_str())
                                                {
                                                    None
                                                } else {
                                                    Some(key_owned.clone())
                                                };
                                            cx.notify();
                                        }
                                        BreakdownDim::TokenType => {}
                                    }
                                }))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(7.0))
                                .child(div().flex_none().size(px(8.0)).rounded(px(2.5)).bg(color))
                                .child(
                                    div()
                                        .truncate()
                                        .when(dim == BreakdownDim::Model && !is_rest_row, |el| {
                                            el.font_family("JetBrains Mono").text_size(px(11.5))
                                        })
                                        .when(dim != BreakdownDim::Model || is_rest_row, |el| {
                                            el.text_size(px(12.0))
                                        })
                                        .text_color(if is_rest_row {
                                            t.c("text-secondary")
                                        } else {
                                            t.c("fill-ink")
                                        })
                                        .child(slice.label.clone()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(58.0))
                                .text_right()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("fill-ink"))
                                .child(val_str),
                        )
                        .when(show_side, |el| {
                            el.child(
                                div()
                                    .w(px(54.0))
                                    .text_right()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(side_str),
                            )
                        })
                        .child(
                            div()
                                .w(px(34.0))
                                .text_right()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(share_pct),
                        ),
                );
            }

            let sum_text = if dim == BreakdownDim::TokenType {
                format_tokens_unit(bd.total_value, t.zh, token_unit)
            } else {
                format_metric(bd.total_value, metric, t.zh, token_unit)
            };
            let count = bd.total_count;
            let in_n = match (dim, t.zh) {
                (BreakdownDim::Model, false) => format!("across {count} models"),
                (BreakdownDim::Project, false) => format!("across {count} projects"),
                (BreakdownDim::Agent, false) => format!("across {count} agents"),
                (BreakdownDim::TokenType, false) => format!("{count} token types"),
                (BreakdownDim::Model, true) => format!("{count} 个模型"),
                (BreakdownDim::Project, true) => format!("{count} 个项目"),
                (BreakdownDim::Agent, true) => format!("{count} 个智能体"),
                (BreakdownDim::TokenType, true) => format!("{count} 类 token"),
            };
            let sub_meta: String = if dim == BreakdownDim::TokenType {
                match figures.cache_share {
                    Some(s) if t.zh => format!("{:.1}% 来自缓存", s * 100.0),
                    Some(s) => format!("{:.1}% from cache", s * 100.0),
                    None => String::new(),
                }
            } else if metric == LiveMetric::Cost {
                let tok = format_tokens_unit(figures.total_tokens, t.zh, token_unit);
                if t.zh {
                    format!("{tok} token")
                } else {
                    format!("{tok} tokens")
                }
            } else if let Some(cost) = figures.parts.cost {
                if t.zh {
                    format!("按 API 价格 {}", format_cost(cost))
                } else {
                    format!("{} at API prices", format_cost(cost))
                }
            } else {
                t.tr("No price", "无价格").to_string()
            };

            let table_wrap = if expanded {
                col().mx(px(-6.0)).child(header_row).child(
                    div()
                        .id("live-usg-bd-scroll")
                        .max_h(px(300.0))
                        .overflow_y_scrollbar()
                        .child(rows_col),
                )
            } else {
                col().mx(px(-6.0)).child(header_row).child(rows_col)
            };

            col()
                .child(
                    row().gap(px(18.0)).pb(px(10.0)).child(donut).child(
                        col()
                            .min_w_0()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(22.0))
                                    .line_height(px(28.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(sum_text),
                            )
                            .child(card_meta(in_n, t))
                            .when(!sub_meta.is_empty(), |el| el.child(card_meta(sub_meta, t))),
                    ),
                )
                .child(table_wrap)
                .when(bd.can_expand, |el| {
                    let toggle_text: SharedString = if expanded {
                        if t.zh {
                            "收起至前 5 项".into()
                        } else {
                            "Show top 5".into()
                        }
                    } else if t.zh {
                        format!("展开全部 {count} 项").into()
                    } else {
                        format!("Show all {count}").into()
                    };
                    el.child(
                        row()
                            .id("live-usg-bd-expand")
                            .mt(px(6.0))
                            .h(px(26.0))
                            .justify_center()
                            .gap(px(4.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(toggle_text)
                            .child(icon("ArrowDown01Icon", 13.0, t.c("text-tertiary")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_usage.breakdown_expanded =
                                    !this.live_usage.breakdown_expanded;
                                cx.notify();
                            })),
                    )
                })
        };

        well(t)
            .h_full()
            .child(
                card_head(t.tr("Breakdown", "明细"), t)
                    .flex_wrap()
                    .justify_between()
                    .py(px(6.0))
                    .child(tabs),
            )
            .child(div().px(px(14.0)).pt(px(4.0)).pb(px(12.0)).child(body))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_live_activity_card(
        &self,
        snapshot: &UsageSnapshot,
        days: &[DayAggregate],
        metric: LiveMetric,
        scope: LiveScope,
        token_unit: TokenUnit,
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        const WEEKS: usize = 53;
        const GAP: f32 = 3.0;
        let heat = compute_heatmap(snapshot, days, WEEKS, metric, scope);
        let cells_w = (width - 28.0 - 26.0 - 4.0).max(0.0);
        let cell = ((cells_w - GAP * (WEEKS as f32 - 1.0)) / WEEKS as f32).max(3.0);
        let sel = self.live_usage.selected_day_ms;
        let palette = heat_palette(t);

        let mut selected_info: Option<SharedString> = None;
        let mut month_row = div().relative().h(px(16.0)).ml(px(26.0));
        let mut last_month_col: Option<usize> = None;
        let mut grid = row().gap(px(GAP)).items_start();

        for (w, column) in heat.columns.iter().enumerate() {
            if let Some(Some(first)) = column.first() {
                let dt = local_date_parts(first.day_ms);
                if dt.2 <= 7 && last_month_col.is_none_or(|c| w - c >= 3) {
                    last_month_col = Some(w);
                    month_row = month_row.child(
                        div()
                            .absolute()
                            .left(px(w as f32 * (cell + GAP)))
                            .top_0()
                            .whitespace_nowrap()
                            .text_size(px(11.0))
                            .line_height(px(14.0))
                            .text_color(t.c("text-tertiary"))
                            .child(month_label(dt.1, t)),
                    );
                }
            }
            let mut week_col = col().gap(px(GAP));
            for (d, cell_opt) in column.iter().enumerate() {
                let Some(c) = cell_opt else {
                    week_col = week_col.child(div().size(px(cell)));
                    continue;
                };
                if c.future {
                    week_col = week_col.child(
                        div()
                            .size(px(cell))
                            .rounded(px(2.5))
                            .border_1()
                            .border_color(t.c("border-subtle")),
                    );
                    continue;
                }
                let base = palette[usize::from(c.level.min(4))];
                let fill = if c.in_range || c.level == 0 {
                    base
                } else {
                    Hsla { s: 0.0, ..base }
                };
                let day_ms = c.day_ms;
                let is_sel = sel == Some(day_ms);
                let is_today = day_ms == snapshot.today;
                if is_sel {
                    let extra = match c.cost {
                        Some(v) if v > 0.0 => format!(" · {}", format_cost(v)),
                        _ if c.requests > 0 => format!(
                            " · {} {}",
                            c.requests,
                            if scope == LiveScope::Kettu {
                                t.tr("turns", "轮")
                            } else {
                                t.tr("req", "次")
                            }
                        ),
                        _ => String::new(),
                    };
                    selected_info = Some(
                        format!(
                            "{}: {} {}{extra}",
                            format_local_date(day_ms),
                            format_tokens_unit(c.tokens, t.zh, token_unit),
                            t.tr("tokens", "token")
                        )
                        .into(),
                    );
                }
                let tip_val = if c.value > 0.0 {
                    format_metric(c.value, metric, t.zh, token_unit)
                } else {
                    t.tr("No usage", "无用量").to_string()
                };
                let tip: SharedString = format!("{} · {tip_val}", format_local_date(day_ms)).into();
                week_col = week_col.child(
                    div()
                        .id(("live-usg-heat", w * 7 + d))
                        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                        .size(px(cell))
                        .rounded(px(2.5))
                        .bg(fill)
                        .cursor_pointer()
                        .when(is_today && !is_sel, |el| {
                            el.border_1().border_color(t.c("fill-ink"))
                        })
                        .when(is_sel, |el| el.border_1().border_color(t.c("accent")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_usage.selected_day_ms =
                                if this.live_usage.selected_day_ms == Some(day_ms) {
                                    None
                                } else {
                                    Some(day_ms)
                                };
                            cx.notify();
                        })),
                );
            }
            grid = grid.child(week_col);
        }

        let weekday_col = col()
            .w(px(26.0))
            .flex_none()
            .gap(px(GAP))
            .children((0..7).map(|d| {
                let label = match d {
                    0 => t.tr("Mon", "一"),
                    2 => t.tr("Wed", "三"),
                    4 => t.tr("Fri", "五"),
                    _ => "",
                };
                div()
                    .h(px(cell))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(label)
            }));

        let range_name = match self.live_usage.range {
            LiveRange::Today => t.tr("Today", "今天"),
            LiveRange::Days7 => t.tr("last 7 days", "近 7 天"),
            LiveRange::Days30 => t.tr("last 30 days", "近 30 天"),
            LiveRange::Days90 => t.tr("last 90 days", "近 90 天"),
            LiveRange::Year => t.tr("last year", "近一年"),
            LiveRange::All => t.tr("all time", "全部时间"),
            LiveRange::Custom => t.tr("selected range", "所选日期"),
        };
        let meta: SharedString = selected_info.unwrap_or_else(|| {
            if heat.has_out_of_range {
                if t.zh {
                    format!("近 12 个月 · {range_name}以外的日子显示为灰色").into()
                } else {
                    format!("Last 12 months · days outside {range_name} are gray").into()
                }
            } else {
                t.tr("Last 12 months", "近 12 个月").into()
            }
        });

        let legend = row()
            .flex_none()
            .gap(px(3.0))
            .text_size(px(11.5))
            .text_color(t.c("text-tertiary"))
            .child(div().mr(px(3.0)).child(t.tr("Less", "少")))
            .children(
                palette
                    .iter()
                    .map(|c| div().size(px(10.0)).rounded(px(2.5)).bg(*c)),
            )
            .child(div().ml(px(3.0)).child(t.tr("More", "多")));

        let busiest = heat
            .weekday_totals
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .filter(|(_, v)| **v > 0.0 && heat.total_value > 0.0)
            .map(|(i, v)| (i, v / heat.total_value));
        let (daily_avg, daily_tail) = if heat.active_days > 0 && heat.total_value > 0.0 {
            (
                format_metric(
                    heat.total_value / heat.active_days as f64,
                    metric,
                    t.zh,
                    token_unit,
                ),
                t.tr("on active days", "按活跃天").to_string(),
            )
        } else {
            (t.tr("None", "无").into(), String::new())
        };
        let days_str = |n: usize| -> String {
            if n == 0 {
                t.tr("None", "无").into()
            } else if t.zh {
                format!("{n} 天")
            } else if n == 1 {
                "1 day".into()
            } else {
                format!("{n} days")
            }
        };
        let longest_tail = match heat.longest_streak_range {
            Some((from, to)) if from == to => format_local_month_day(from, t),
            Some((from, to)) => format!(
                "{}–{}",
                format_local_month_day(from, t),
                format_local_month_day(to, t)
            ),
            None => String::new(),
        };
        let stats: [(&str, String, String); 5] = [
            (
                t.tr("Active days", "活跃天数"),
                heat.active_days.to_string(),
                if t.zh {
                    format!("/ {} 天", heat.total_days)
                } else {
                    format!("of {}", heat.total_days)
                },
            ),
            (t.tr("Daily average", "日均"), daily_avg, daily_tail),
            (
                t.tr("Current streak", "当前连续天数"),
                days_str(heat.current_streak),
                String::new(),
            ),
            (
                t.tr("Longest streak", "最长连续天数"),
                days_str(heat.longest_streak),
                longest_tail,
            ),
            (
                t.tr("Busiest weekday", "最活跃的星期几"),
                busiest.map_or(t.tr("None", "无").into(), |(i, _)| {
                    weekday_name(i, t).to_string()
                }),
                busiest.map_or(String::new(), |(_, share)| format!("{:.0}%", share * 100.0)),
            ),
        ];
        let stats_row = row().flex_wrap().px(px(14.0)).pb(px(12.0)).children(
            stats
                .into_iter()
                .enumerate()
                .map(|(i, (label, value, tail))| {
                    col()
                        .flex_1()
                        .min_w(px(96.0))
                        .pt(px(8.0))
                        .pl(px(if i == 0 { 0.0 } else { 12.0 }))
                        .when(i > 0, |el| {
                            el.border_l_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .line_height(px(16.0))
                                .text_color(t.c("text-tertiary"))
                                .child(label),
                        )
                        .child(
                            row()
                                .items_baseline()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .line_height(px(20.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(value),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(tail),
                                ),
                        )
                }),
        );

        well(t)
            .h_full()
            .child(
                card_head(t.tr("Activity", "活动"), t)
                    .child(card_meta(meta, t).flex_1())
                    .child(legend),
            )
            .child(
                col()
                    .px(px(14.0))
                    .pb(px(6.0))
                    .overflow_hidden()
                    .child(month_row)
                    .child(row().items_start().child(weekday_col).child(grid)),
            )
            .child(stats_row)
    }
}

/// Five heat steps: the card's empty cell, then the fox orange laid over the surface.
fn heat_palette(t: Theme) -> [Hsla; 5] {
    let surface = t.c("bg-surface");
    let hue = t.c("heat-hue");
    let steps: [f32; 3] = if t.dark {
        [0.20, 0.40, 0.66]
    } else {
        [0.16, 0.36, 0.62]
    };
    [
        t.c("heat-0"),
        mix(surface, hue, steps[0]),
        mix(surface, hue, steps[1]),
        mix(surface, hue, steps[2]),
        mix(hue, t.c("fill-ink"), if t.dark { 0.09 } else { 0.07 }),
    ]
}

fn month_label(month: u8, t: Theme) -> String {
    const EN: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if t.zh {
        format!("{month}月")
    } else {
        EN[usize::from(month.clamp(1, 12) - 1)].to_string()
    }
}

fn weekday_name(mon0: usize, t: Theme) -> &'static str {
    const EN: [&str; 7] = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    const ZH: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    if t.zh { ZH[mon0 % 7] } else { EN[mon0 % 7] }
}

fn compute_previous_figures(
    snapshot: &UsageSnapshot,
    days: &[DayAggregate],
    agent_filter: Option<&str>,
) -> Option<FiguresSummary> {
    if snapshot.compare_kind == "before" {
        return Some(compute_figures(
            days,
            snapshot.compare_from,
            snapshot.compare_to,
        ));
    }
    if snapshot.compare_kind == "sameTime"
        && let Some(same_time) = &snapshot.same_time_summary
    {
        let starts = [snapshot.compare_from, snapshot.compare_to];
        let prev_days = aggregate_days(same_time, &starts, agent_filter);
        return Some(compute_figures(
            &prev_days,
            snapshot.compare_from,
            snapshot.compare_to,
        ));
    }
    None
}

/// Each limit's shown share (used or left) and its level: 0 ok, 1 warning, 2 reached.
fn limit_windows(limits: &[PlanLimit], view: LimitView, now: i64) -> Vec<(f32, u8)> {
    limits
        .iter()
        .map(|lim| {
            let used = if lim.resets_at.is_some_and(|r| r <= now) {
                0.0
            } else {
                (lim.used_percent.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0) as f32
            };
            let level = if lim.state == "reached" || used >= 0.9 {
                2
            } else if lim.state == "warning" || used >= 0.7 {
                1
            } else {
                0
            };
            let shown = if view == LimitView::Used {
                used
            } else {
                1.0 - used
            };
            (shown, level)
        })
        .collect()
}

fn level_color(level: u8, t: Theme) -> Hsla {
    match level {
        2 => t.c("limit-bad"),
        1 => t.c("limit-warn"),
        _ => t.c("limit-ok"),
    }
}

/// Concentric rings with optional elapsed-time track segment (`passed`), first window innermost.
fn plan_ring_with_pace(windows: &[(f32, u8, Option<f32>)], size: f32, t: Theme) -> Div {
    // The first stroke/gap that keeps the hole open.
    let n = windows.len().max(1) as f32;
    let (stroke, gap) = if size <= 16.0 {
        (2.4, 0.0)
    } else {
        [(6.0, 2.5), (5.0, 1.5), (4.0, 1.5), (3.0, 1.0)]
            .into_iter()
            .find(|(st, g)| size / 2.0 - n * (st + g) >= *st)
            .unwrap_or((2.0, 1.0))
    };
    let track_alpha = if t.dark { 0.24 } else { 0.16 };
    let passed_alpha = if t.dark { 0.42 } else { 0.30 };
    let rings: Vec<(f32, f32, Hsla, Option<f32>)> = windows
        .iter()
        .enumerate()
        .map(|(i, &(v, l, p))| {
            let outer_index = windows.len() - 1 - i;
            let r = size / 2.0 - stroke / 2.0 - outer_index as f32 * (stroke + gap);
            (r, v, level_color(l, t), p)
        })
        .collect();
    div().flex_none().size(px(size)).child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let center = point(
                    px(px_val(bounds.origin.x) + size / 2.0),
                    px(px_val(bounds.origin.y) + size / 2.0),
                );
                for &(r, v, color, passed) in &rings {
                    if let Some(path) =
                        stroke_arc_path(center, r, -FRAC_PI_2, TAU - 0.001, stroke, LineCap::Butt)
                    {
                        window.paint_path(path, color.opacity(track_alpha));
                    }
                    if let Some(p) = passed
                        && p > 0.0
                        && let Some(path) = stroke_arc_path(
                            center,
                            r,
                            -FRAC_PI_2,
                            TAU * p.min(0.999),
                            stroke,
                            LineCap::Butt,
                        )
                    {
                        window.paint_path(path, color.opacity(passed_alpha));
                    }
                    if v > 0.0 {
                        let cap = if v >= 1.0 {
                            LineCap::Butt
                        } else {
                            LineCap::Round
                        };
                        if let Some(path) =
                            stroke_arc_path(center, r, -FRAC_PI_2, TAU * v.min(0.999), stroke, cap)
                        {
                            window.paint_path(path, color);
                        }
                    }
                }
            },
        )
        .size_full(),
    )
}

fn percent_color(level: u8, t: Theme) -> Hsla {
    match level {
        2 => t.c("danger"),
        1 => t.c("limit-warn"),
        _ => t.c("text-primary"),
    }
}

fn format_plan_balance(balance: &crate::usage_live::PlanBalance, t: Theme) -> String {
    match balance.currency.as_str() {
        "USD" => format!("${:.2}", balance.amount),
        "EUR" => format!("€{:.2}", balance.amount),
        "GBP" => format!("£{:.2}", balance.amount),
        "CNY" => format!("¥{:.2}", balance.amount),
        "credits" => format!("{:.0} {}", balance.amount, t.tr("credits", "积分")),
        "requests" => format!("{:.0} {}", balance.amount, t.tr("requests", "次")),
        other => format!("{:.2} {other}", balance.amount),
    }
}

fn render_provenance_badge(
    id: impl Into<gpui::ElementId>,
    provenance: &[QuotaProvenance],
    merged_extra: usize,
    t: Theme,
) -> Option<AnyElement> {
    let total = provenance.len().max(merged_extra.saturating_add(1));
    if provenance.len() <= 1 && merged_extra == 0 {
        return None;
    }
    let label: SharedString = if t.zh {
        format!("{total} 个来源").into()
    } else {
        format!("{total} sources").into()
    };
    let mut lines: Vec<String> = Vec::new();
    for entry in provenance {
        let kind_label = match entry.kind.as_str() {
            "native" => t.tr("Subscription", "订阅"),
            "plugin" => t.tr("Plugin", "插件"),
            _ => t.tr("Provider", "模型 API"),
        };
        let suffix = if entry.winner {
            if t.zh { " · 最新" } else { " · latest" }
        } else {
            ""
        };
        lines.push(format!("{} ({kind_label}){suffix}", entry.title));
    }
    let tip: SharedString = if lines.is_empty() {
        label.clone()
    } else {
        lines.join("\n").into()
    };
    Some(
        div()
            .id(id)
            .flex_none()
            .px(px(6.0))
            .rounded(px(6.0))
            .bg(t.c("bg-selected"))
            .text_size(px(10.5))
            .line_height(px(18.0))
            .text_color(t.c("text-secondary"))
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .child(label)
            .into_any_element(),
    )
}

fn render_limits_ring_and_lines(
    limits: &[PlanLimit],
    view: LimitView,
    now: i64,
    t: Theme,
) -> (Div, Vec<i64>) {
    let windows = limit_windows(limits, view, now);
    let paces: Vec<Option<crate::usage_live::WindowPace>> = limits
        .iter()
        .map(|lim| compute_window_pace(lim, now))
        .collect();
    let ring_specs: Vec<(f32, u8, Option<f32>)> = windows
        .iter()
        .zip(&paces)
        .map(|(&(v, l), pace)| {
            let passed = (view == LimitView::Used)
                .then(|| pace.map(|p| p.passed))
                .flatten();
            (v, l, passed)
        })
        .collect();
    let ring = plan_ring_with_pace(&ring_specs, 80.0, t);
    let show_all_below = limits.len() <= 2;

    let mut shown_below_resets: Vec<i64> = Vec::new();
    let lines = col()
        .flex_1()
        .min_w_0()
        .gap(px(if windows.len() <= 2 { 6.0 } else { 3.0 }))
        .children(
            limits
                .iter()
                .zip(&windows)
                .zip(&paces)
                .map(|((lim, &(v, l)), pace)| {
                    let has_future_reset = lim.resets_at.is_some_and(|r| r > now);
                    let reached = has_future_reset
                        && (lim.state == "reached"
                            || lim.used_percent.unwrap_or(0.0).round() >= 100.0);
                    let projected_out = if reached {
                        None
                    } else {
                        pace.and_then(|p| p.out_at)
                    };
                    let show_reset_below =
                        has_future_reset && (show_all_below || reached || projected_out.is_some());
                    if show_reset_below && let Some(r) = lim.resets_at {
                        shown_below_resets.push(r);
                    }
                    let right_val: SharedString = if reached {
                        t.tr("Reached", "已用完").into()
                    } else {
                        format!("{:.0}%", v * 100.0).into()
                    };
                    let pace_line: Option<SharedString> = projected_out.map(|out_at| {
                        let eta = format_reset_short(out_at, now, t);
                        if t.zh {
                            format!("预计 {eta}后用完").into()
                        } else {
                            format!("Runs out in {eta}").into()
                        }
                    });
                    let reset_line: Option<SharedString> = show_reset_below
                        .then_some(lim.resets_at)
                        .flatten()
                        .map(|r| format_reset_relative(r, now, t).into());
                    let amount_line: Option<SharedString> = lim.amount.as_ref().map(|a| {
                        let unit = match a.unit.as_str() {
                            "credits" => t.tr("credits", "积分"),
                            "requests" => t.tr("requests", "次"),
                            other => other,
                        };
                        format!("{:.0} / {:.0} {unit}", a.used, a.total).into()
                    });
                    col()
                        .gap(px(1.0))
                        .child(
                            row()
                                .text_size(px(12.5))
                                .line_height(px(18.0))
                                .text_color(t.c("text-secondary"))
                                .child(div().flex_1().min_w_0().truncate().child(lim.label.clone()))
                                .child(
                                    div()
                                        .ml(px(8.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(percent_color(l, t))
                                        .child(right_val),
                                ),
                        )
                        .when_some(pace_line, |el, txt| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .text_color(t.c("limit-warn"))
                                    .child(txt),
                            )
                        })
                        .when_some(reset_line, |el, txt| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(txt),
                            )
                        })
                        .when_some(amount_line, |el, txt| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(txt),
                            )
                        })
                }),
        );
    (
        row().gap(px(14.0)).child(ring).child(lines),
        shown_below_resets,
    )
}

fn render_quota_card_footer(
    limits: &[PlanLimit],
    balances: &[crate::usage_live::PlanBalance],
    shown_below_resets: &[i64],
    now: i64,
    t: Theme,
) -> Option<Div> {
    let next_reset = limits
        .iter()
        .filter_map(|lim| lim.resets_at.filter(|r| *r > now).map(|r| (r, lim)))
        .min_by_key(|(r, _)| *r);
    let earliest_already_shown = next_reset.is_some_and(|(r, _)| {
        shown_below_resets
            .iter()
            .any(|&shown| (shown - r).abs() < 60_000)
    });
    let show_footer_reset = match next_reset {
        Some(_) => !earliest_already_shown,
        None => !limits.is_empty(),
    };
    let has_balances = !balances.is_empty();
    (show_footer_reset || has_balances).then(|| {
        let mut foot = row()
            .flex_wrap()
            .min_h(px(30.0))
            .pt(px(8.0))
            .gap(px(8.0))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(12.0))
            .text_color(t.c("text-tertiary"));
        if show_footer_reset {
            foot = foot.child(
                row()
                    .gap(px(5.0))
                    .min_w_0()
                    .child(icon("Clock01Icon", 13.0, t.c("text-tertiary")))
                    .child(match next_reset {
                        Some((r, lim)) => row()
                            .gap(px(4.0))
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(format_reset_short(r, now, t)),
                            )
                            .child(div().truncate().child(format!("· {}", lim.label))),
                        None => row().child(t.tr("Not started", "还没开始")),
                    }),
            );
        }
        if has_balances {
            foot = foot.child(row().ml_auto().flex_wrap().gap(px(8.0)).children(
                balances.iter().map(|b| {
                    row().gap(px(4.0)).child(b.label.clone()).child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(format_plan_balance(b, t)),
                    )
                }),
            ));
        }
        foot
    })
}

fn render_live_plan_card(
    card_idx: usize,
    card: &PlanCard,
    provenance: Option<&CardProvenanceMeta>,
    reorder_controls: Option<Div>,
    view: LimitView,
    now: i64,
    t: Theme,
) -> Div {
    let (body_row, shown_below_resets) = render_limits_ring_and_lines(&card.limits, view, now, t);
    let end_line =
        render_quota_card_footer(&card.limits, &card.balances, &shown_below_resets, now, t);
    let prov_badge = provenance.and_then(|meta| {
        render_provenance_badge(
            ("live-usg-plan-prov", card_idx),
            &meta.provenance,
            meta.merged_external_count,
            t,
        )
    });

    let mark = live_agent_mark(&card.harness_id);
    col()
        .min_w_0()
        .pt(px(12.0))
        .px(px(14.0))
        .pb(px(10.0))
        .gap(px(12.0))
        .rounded(px(12.0))
        .bg(t.c("usage-well"))
        .child(
            row()
                .flex_wrap()
                .min_h(px(22.0))
                .gap(px(6.0))
                .child(icon(mark, 16.0, agent_mark_color(mark, t)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(card.name.clone()),
                )
                .when_some(card.tier.clone(), |el, tier| {
                    el.child(
                        div()
                            .flex_none()
                            .px(px(7.0))
                            .rounded(px(6.0))
                            .bg(t.c("bg-hover"))
                            .text_size(px(11.5))
                            .line_height(px(20.0))
                            .text_color(t.c("text-secondary"))
                            .child(tier),
                    )
                })
                .when_some(prov_badge, |el, badge| el.child(badge))
                .when_some(reorder_controls, |el, ctrls| el.child(ctrls)),
        )
        .child(body_row)
        .when_some(end_line, |el, foot| el.child(foot))
}

fn render_external_quota_card(
    card_idx: usize,
    card: &ExternalQuotaCard,
    view: LimitView,
    now: i64,
    t: Theme,
) -> Div {
    let (body_el, shown_below_resets) = if !card.limits.is_empty() {
        render_limits_ring_and_lines(&card.limits, view, now, t)
    } else if card.has_error || card.state == "error" {
        (
            row()
                .gap(px(6.0))
                .text_size(px(12.0))
                .text_color(t.c("danger"))
                .child(icon("Alert02Icon", 14.0, t.c("danger")))
                .child(t.tr("Failed to read quota", "读取额度失败")),
            Vec::new(),
        )
    } else if card.state == "reading" {
        (
            row()
                .gap(px(6.0))
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(icon("RefreshIcon", 13.0, t.c("text-tertiary")))
                .child(t.tr("Reading…", "读取中…")),
            Vec::new(),
        )
    } else {
        (
            row()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No quota windows reported", "未返回额度窗口")),
            Vec::new(),
        )
    };
    let end_line =
        render_quota_card_footer(&card.limits, &card.balances, &shown_below_resets, now, t);
    let prov_badge =
        render_provenance_badge(("live-usg-ext-prov", card_idx), &card.provenance, 0, t);
    let pooled_badge: Option<SharedString> = card.pooled_count.filter(|&n| n > 1).map(|n| {
        if t.zh {
            format!("{n} 个账号池").into()
        } else {
            format!("Pool of {n}").into()
        }
    });
    let mark = card
        .brand
        .as_deref()
        .map(live_agent_mark)
        .unwrap_or("PlugSocketIcon");

    col()
        .min_w_0()
        .pt(px(12.0))
        .px(px(14.0))
        .pb(px(10.0))
        .gap(px(12.0))
        .rounded(px(12.0))
        .bg(t.c("usage-well"))
        .when(card.active_route, |el| {
            el.border_1().border_color(t.c("accent"))
        })
        .child(
            row()
                .flex_wrap()
                .min_h(px(22.0))
                .gap(px(6.0))
                .child(icon(mark, 16.0, agent_mark_color(mark, t)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(card.title.clone()),
                )
                .when_some(card.tier.clone(), |el, tier| {
                    el.child(pill_badge(tier, t.c("bg-hover"), t.c("text-secondary")))
                })
                .when_some(pooled_badge, |el, pooled| {
                    el.child(pill_badge(pooled, t.c("bg-subtle"), t.c("text-tertiary")))
                })
                .when(card.active_route, |el| {
                    el.child(pill_badge(
                        t.tr("Active", "当前路由"),
                        t.c("bg-selected"),
                        t.c("accent"),
                    ))
                })
                .when(card.has_error || card.state == "error", |el| {
                    el.child(pill_badge(
                        t.tr("Error", "错误"),
                        t.c("danger-tint"),
                        t.c("danger"),
                    ))
                })
                .when_some(prov_badge, |el, badge| el.child(badge)),
        )
        .child(body_el)
        .when_some(end_line, |el, foot| el.child(foot))
}

/// Windows resetting within the next 7 days, soonest first.
fn render_resets_ahead_card(
    resets: &[ResetAheadEntry<'_>],
    view: LimitView,
    now: i64,
    t: Theme,
) -> Div {
    let body = if resets.is_empty() {
        row()
            .flex_1()
            .min_h(px(80.0))
            .items_center()
            .text_size(px(12.5))
            .text_color(t.c("text-tertiary"))
            .child(t.tr(
                "No windows reset in the next 7 days.",
                "未来 7 天没有窗口重置。",
            ))
    } else {
        col().gap(px(6.0)).children(resets.iter().map(|entry| {
            let used = (entry.limit.used_percent.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0) as f32;
            let level = if entry.limit.state == "reached" || used >= 0.9 {
                2
            } else if entry.limit.state == "warning" || used >= 0.7 {
                1
            } else {
                0
            };
            let shown = if view == LimitView::Used {
                used
            } else {
                1.0 - used
            };
            let mark = live_agent_mark(&entry.card.harness_id);
            row()
                .gap(px(8.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .child(
                    div()
                        .flex_none()
                        .size(px(6.0))
                        .rounded(px(3.0))
                        .bg(level_color(level, t)),
                )
                .child(
                    div()
                        .w(px(54.0))
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(format_reset_short(entry.at_ms, now, t)),
                )
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(5.0))
                        .child(icon(mark, 13.0, agent_mark_color(mark, t)))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(t.c("text-secondary"))
                                .child(format!("{} · {}", entry.card.name, entry.limit.label)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(percent_color(level, t))
                        .child(format!("{:.0}%", shown * 100.0)),
                )
        }))
    };

    col()
        .min_w_0()
        .pt(px(12.0))
        .px(px(14.0))
        .pb(px(10.0))
        .gap(px(10.0))
        .rounded(px(12.0))
        .bg(t.c("usage-well"))
        .child(
            row()
                .h(px(22.0))
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(t.tr("Resets ahead", "即将重置")),
                )
                .child(card_meta(t.tr("Next 7 days", "未来 7 天"), t)),
        )
        .child(body)
}

impl Workbench {
    /// Width of the sidebar's plan limits popover.
    pub(crate) const PLAN_POPOVER_W: f32 = 320.0;

    /// The sidebar plan button's popover: every account's limits, the Used / Left switch and
    /// a row that opens the Usage page.
    pub(crate) fn render_plan_popover(
        &self,
        host: SharedString,
        current_key: Option<&str>,
        demo_signed_in: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let show_left = self.show_plan_limit_left();
        let view = if show_left {
            LimitView::Left
        } else {
            LimitView::Used
        };
        let now = now_ms();
        let demo_cards: Vec<PlanCard>;
        let raw_cards: &[PlanCard] = if self.live.is_some() {
            self.live_usage.plan_cards()
        } else if demo_signed_in {
            demo_cards = crate::sidebar::plan_ring::demo_plan_cards(t);
            &demo_cards
        } else {
            &[]
        };
        let mut cards = crate::sidebar::plan_ring::popover_cards(raw_cards, current_key, now);
        if self.live.is_some() && cards.len() > 1 {
            let pin_first = current_key.is_some_and(|k| cards[0].card_key() == k);
            if pin_first {
                let first = cards[0];
                let mut rest = sort_plan_cards(
                    &cards[1..],
                    self.live_usage.quota_sort,
                    now,
                    &self.live_usage.card_order,
                );
                cards.clear();
                cards.push(first);
                cards.append(&mut rest);
            } else {
                cards = sort_plan_cards(
                    &cards,
                    self.live_usage.quota_sort,
                    now,
                    &self.live_usage.card_order,
                );
            }
        }
        // Shell padding and border, then the well's padding.
        let inner = Self::PLAN_POPOVER_W - 12.0 - 8.0;
        let half = (inner - 4.0) / 2.0;
        let wide = full_width_cards(&cards);

        let head = row()
            .px(px(8.0))
            .pt(px(2.0))
            .pb(px(6.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Plan limits", "套餐限额")),
            )
            .child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(host),
            )
            .child(
                seg_track(t)
                    .flex_none()
                    .child(
                        seg_btn(
                            "plan-pop-used",
                            t.tr("Used", "已用"),
                            None,
                            view == LimitView::Used,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_limit_display(false);
                            this.pages.usage.set_left_view(false);
                            this.sync_live_settings(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "plan-pop-left",
                            t.tr("Left", "剩余"),
                            None,
                            view == LimitView::Left,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_limit_display(true);
                            this.pages.usage.set_left_view(true);
                            this.sync_live_settings(cx);
                            cx.notify();
                        })),
                    ),
            );

        let body = if cards.is_empty() {
            div()
                .p(px(8.0))
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(t.c("text-tertiary"))
                .whitespace_normal()
                .child(
                    if self.live_usage.is_loading() || self.live_usage.limits_in_flight.is_some() {
                        t.tr("Reading plan limits…", "正在读取套餐限额…")
                    } else {
                        t.tr(
                            "No agent has reported plan limits yet.",
                            "还没有智能体报告套餐限额。",
                        )
                    },
                )
        } else {
            row().flex_wrap().items_start().gap(px(4.0)).children(
                cards.into_iter().enumerate().map(|(i, card)| {
                    let full = wide[i];
                    render_popover_plan_card(card, show_left, now, t)
                        .id(("plan-pop-card", i))
                        .w(px(if full { inner } else { half }))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.live_usage.view = LiveUsageView::Quota;
                            this.navigate(crate::Page::Usage, window, cx);
                        }))
                }),
            )
        };

        col()
            .child(head)
            .child(
                div()
                    .id("plan-pop-well")
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .p(px(4.0))
                    .rounded(px(10.0))
                    .bg(t.c("menu-well"))
                    .child(body),
            )
            .child(
                row()
                    .id("plan-pop-open-usage")
                    .role(gpui::Role::Button)
                    .h(px(30.0))
                    .mt(px(4.0))
                    .px(px(8.0))
                    .gap(px(10.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("bg-selected")))
                    .focus_visible(|s| s.bg(t.c("bg-selected")))
                    .text_color(t.c("text-primary"))
                    .child(icon("PieChartIcon", 16.0, t.c("icon-default")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(t.tr("Open Usage", "打开用量")),
                    )
                    .child(icon("ArrowRight01Icon", 14.0, t.c("icon-default")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.navigate(crate::Page::Usage, window, cx);
                    })),
            )
    }
}

fn render_popover_plan_card(card: &PlanCard, show_left: bool, now: i64, t: Theme) -> Div {
    use crate::sidebar::plan_ring::{
        LimitLevel, card_ring_sizes, card_windows, format_balance_amount, render_plan_rings,
        shown_percent,
    };

    let ordered_windows = card_windows(&card.limits, now);
    let mark = live_agent_mark(&card.harness_id);
    let amounts: Vec<String> = ordered_windows
        .iter()
        .filter_map(|w| {
            let amt = w.amount.as_ref()?;
            let unit = match amt.unit.as_str() {
                "credits" => t.tr("credits", "积分"),
                "requests" => t.tr("premium requests", "高级请求"),
                other => other,
            };
            Some(format!("{:.0} / {:.0} {unit}", amt.used, amt.total))
        })
        .collect();
    let has_footer = !amounts.is_empty() || !card.balances.is_empty();

    let body =
        match plan_pools(card) {
            Some(pools) => row().children(pools.into_iter().enumerate().map(|(i, (name, idx))| {
                // Longest window first (outermost first) for lines, reversed (innermost first) for rings.
                let mut pool_windows: Vec<_> = idx
                    .into_iter()
                    .filter_map(|k| {
                        let raw = &card.limits[k];
                        ordered_windows.iter().find(|w| w.id == raw.window).cloned()
                    })
                    .collect();
                pool_windows.sort_by_key(|a| std::cmp::Reverse(a.window.duration_index()));
                let rings: Vec<(u8, LimitLevel)> = pool_windows
                    .iter()
                    .rev()
                    .map(|w| (shown_percent(w.percent, show_left), w.level))
                    .collect();
                let (stroke, gap) = card_ring_sizes(rings.len(), 32.0);
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.0))
                    .when(i % 2 == 0, |el| el.pr(px(9.0)))
                    .when(i % 2 == 1, |el| {
                        el.pl(px(9.0))
                            .border_l_1()
                            .border_color(t.c("border-subtle"))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(name),
                    )
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(render_plan_rings(&rings, 32.0, stroke, gap, true, t))
                            .child(col().flex_1().min_w_0().children(pool_windows.iter().map(
                                |w| {
                                    popover_window_line(
                                        w.window.short_label(t).into(),
                                        shown_percent(w.percent, show_left),
                                        w.level,
                                        t,
                                    )
                                },
                            ))),
                    )
            })),
            None => {
                let count = ordered_windows.len();
                let ring_el = if count > 0 {
                    let rings: Vec<(u8, LimitLevel)> = ordered_windows
                        .iter()
                        .rev()
                        .map(|w| (shown_percent(w.percent, show_left), w.level))
                        .collect();
                    let (stroke, gap) = card_ring_sizes(count, 36.0);
                    render_plan_rings(&rings, 36.0, stroke, gap, true, t)
                } else {
                    div()
                        .flex_none()
                        .size(px(36.0))
                        .rounded_full()
                        .border_1()
                        .border_color(t.c("border-subtle"))
                };
                row()
                    .gap(px(9.0))
                    .child(ring_el)
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .children(ordered_windows.iter().map(|w| {
                                let label: SharedString = match &w.model {
                                    Some(model) => model.clone().into(),
                                    None => w.window.short_label(t).into(),
                                };
                                popover_window_line(
                                    label,
                                    shown_percent(w.percent, show_left),
                                    w.level,
                                    t,
                                )
                            })),
                    )
            }
        };

    col()
        .min_w_0()
        .p(px(8.0))
        .gap(px(7.0))
        .rounded(px(9.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .cursor_pointer()
        .hover(|s| s.border_color(t.c("focus-ring-color")))
        .child(
            row()
                .gap(px(5.0))
                .child(icon(mark, 14.0, agent_mark_color(mark, t)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(card.name.clone()),
                )
                .when_some(card.tier.clone(), |el, tier| {
                    el.child(
                        div()
                            .ml_auto()
                            .flex_none()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(tier),
                    )
                }),
        )
        .child(body)
        .when(has_footer, |el| {
            el.child(
                col()
                    .gap(px(2.0))
                    .children(amounts.into_iter().map(|amount| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.5))
                            .line_height(px(13.0))
                            .text_color(t.c("text-tertiary"))
                            .child(amount)
                    }))
                    .children(card.balances.iter().map(|bal| {
                        row()
                            .justify_between()
                            .gap(px(4.0))
                            .text_size(px(10.5))
                            .line_height(px(13.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.c("text-tertiary"))
                                    .child(bal.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(t.c("text-primary"))
                                    .child(format_balance_amount(bal.amount, &bal.currency, t)),
                            )
                    })),
            )
        })
}

fn popover_window_line(
    label: SharedString,
    shown: u8,
    level: crate::sidebar::plan_ring::LimitLevel,
    t: Theme,
) -> Div {
    row()
        .text_size(px(11.5))
        .line_height(px(15.0))
        .text_color(t.c("text-tertiary"))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .ml(px(4.0))
                .flex_none()
                .text_color(level.text_color(t))
                .child(format!("{shown}%")),
        )
}

/// The card's pools in first-seen order with their windows' indexes; none unless every window
/// names a pool and there are two or more.
fn plan_pools(card: &PlanCard) -> Option<Vec<(String, Vec<usize>)>> {
    let mut pools: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, lim) in card.limits.iter().enumerate() {
        let name = lim.pool.as_deref().filter(|p| !p.is_empty())?;
        match pools.iter_mut().find(|(n, _)| n == name) {
            Some((_, idx)) => idx.push(i),
            None => pools.push((name.to_owned(), vec![i])),
        }
    }
    (pools.len() >= 2).then_some(pools)
}

/// Pooled cards span the popover's row, and so does a card left alone in its row.
fn full_width_cards(cards: &[&PlanCard]) -> Vec<bool> {
    let mut wide: Vec<bool> = cards.iter().map(|c| plan_pools(c).is_some()).collect();
    let mut pending = None;
    for i in 0..wide.len() {
        if wide[i] {
            if let Some(p) = pending.take() {
                wide[p] = true;
            }
        } else if pending.take().is_none() {
            pending = Some(i);
        }
    }
    if let Some(p) = pending {
        wide[p] = true;
    }
    wide
}

#[allow(clippy::too_many_arguments)]
fn render_live_figures(
    snapshot: &UsageSnapshot,
    figures: &FiguresSummary,
    hourly_span: Option<&FiguresSummary>,
    before: Option<&FiguresSummary>,
    days: &[DayAggregate],
    scope: LiveScope,
    token_unit: TokenUnit,
    narrow: bool,
    t: Theme,
) -> Div {
    let used = figures.active_days > 0;
    let is_today = snapshot.hour_starts.is_some();
    let span = hourly_span.unwrap_or(figures);

    // Mini-bars: the last 7 days for Today, else the days in range.
    let bar_days: Vec<&DayAggregate> = if is_today {
        let week_from = snapshot.range_from - 6 * 86_400_000;
        days.iter()
            .filter(|d| d.day_ms >= week_from && d.day_ms <= snapshot.range_from)
            .collect()
    } else {
        days.iter()
            .filter(|d| d.day_ms >= snapshot.range_from && d.day_ms < snapshot.range_to)
            .collect()
    };
    let bar_count = bar_days.len().max(1);
    let caption = if t.zh {
        format!("{bar_count} 天")
    } else if bar_count == 1 {
        "1 day".into()
    } else {
        format!("{bar_count} days")
    };
    let p = &figures.parts;
    let total_tok = figures.total_tokens;

    // Token mix: the five parts in order, 1.5 apart, each with tooltip.
    let comp_bar = {
        let parts = [
            (
                p.cache_read,
                "part-cache-read",
                t.tr("Cache read", "缓存读取"),
            ),
            (
                p.cache_write,
                "part-cache-write",
                t.tr("Cache write", "缓存写入"),
            ),
            (p.input, "part-input", t.tr("Input", "输入")),
            (p.output, "part-output", t.tr("Output", "输出")),
            (p.reasoning, "part-reasoning", t.tr("Reasoning", "推理")),
        ];
        let mut bar = row().w(px(96.0)).h(px(6.0)).mb(px(11.0)).gap(px(1.5));
        if total_tok > 0.0 {
            for (idx, (v, token, name)) in parts.into_iter().enumerate() {
                if v > 0.0 {
                    let tip: SharedString = format!(
                        "{name} · {} ({:.0}%)",
                        format_tokens_unit(v, t.zh, token_unit),
                        (v / total_tok) * 100.0
                    )
                    .into();
                    bar = bar.child(
                        div()
                            .id(("live-usg-mix", idx))
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .flex_grow((v / total_tok) as f32)
                            .flex_basis(px(0.0))
                            .min_w(px(2.0))
                            .h_full()
                            .rounded(px(2.0))
                            .bg(t.c(token)),
                    );
                }
            }
        } else {
            bar = bar.child(div().size_full().rounded(px(2.0)).bg(t.c("usage-ghost")));
        }
        bar
    };
    let tok_bars = render_mini_bars(
        "live-usg-mini-tok",
        &bar_days,
        |d| d.total_tokens,
        |v| format_tokens_unit(v, t.zh, token_unit),
        t,
    );

    let tok_val = if used {
        format_tokens_unit(total_tok, t.zh, token_unit)
    } else {
        "—".into()
    };
    let tok_line1 = format_versus_hint(snapshot, total_tok, before.map(|b| b.total_tokens), t);
    let tok_line2 = if span.active_days > 0 && used {
        let avg = format_tokens_unit(total_tok / span.active_days as f64, t.zh, token_unit);
        if is_today {
            if t.zh {
                format!(
                    "每小时 {avg} · 用了 {}/{} 小时",
                    span.active_days, span.days_in_range
                )
            } else {
                format!(
                    "{avg}/hr · {}/{} hours active",
                    span.active_days, span.days_in_range
                )
            }
        } else if t.zh {
            format!(
                "每天 {avg} · 用了 {}/{} 天",
                span.active_days, span.days_in_range
            )
        } else {
            format!(
                "{avg}/day · {}/{} days active",
                span.active_days, span.days_in_range
            )
        }
    } else {
        t.tr("No usage", "无用量").into()
    };

    // 2. Requests / Turns card
    let is_turns = scope == LiveScope::Kettu;
    let req_count = if is_turns { p.turns } else { p.requests };
    let prev_req = before.map(|b| {
        if is_turns {
            b.parts.turns as f64
        } else {
            b.parts.requests as f64
        }
    });
    let req_val = if used {
        format_count_compact(req_count)
    } else {
        "—".into()
    };
    let req_line1 = format_versus_hint(snapshot, req_count as f64, prev_req, t);
    let req_line2 = if span.active_days > 0 && req_count > 0 {
        let avg_val =
            format_tokens_unit(req_count as f64 / span.active_days as f64, t.zh, token_unit);
        let per_req_tok = format_tokens_unit(total_tok / req_count as f64, t.zh, token_unit);
        match (is_turns, is_today, t.zh) {
            (false, true, true) => format!("每小时 {avg_val} 次 · 每次 {per_req_tok} token"),
            (false, false, true) => format!("每天 {avg_val} 次 · 每次 {per_req_tok} token"),
            (true, true, true) => format!("每小时 {avg_val} 轮 · 每轮 {per_req_tok} token"),
            (true, false, true) => format!("每天 {avg_val} 轮 · 每轮 {per_req_tok} token"),
            (false, true, false) => format!("{avg_val}/hr · {per_req_tok} tok/req"),
            (false, false, false) => format!("{avg_val}/day · {per_req_tok} tok/req"),
            (true, true, false) => format!("{avg_val}/hr · {per_req_tok} tok/turn"),
            (true, false, false) => format!("{avg_val}/day · {per_req_tok} tok/turn"),
        }
    } else {
        t.tr("No usage", "无用量").into()
    };
    let req_bars = render_mini_bars(
        "live-usg-mini-req",
        &bar_days,
        |d| if is_turns { d.parts.turns } else { d.parts.requests } as f64,
        |v| format_count_compact(v as u64),
        t,
    );

    // 3. Estimated API cost card
    let cost_val = match p.cost {
        Some(c) if used => format_cost(c),
        _ => "—".into(),
    };
    let cost_line1 = match p.cost {
        Some(c) if used => {
            format_versus_hint(snapshot, c, before.map(|b| b.parts.cost.unwrap_or(0.0)), t)
        }
        _ => String::new(),
    };
    let cost_line2 = match p.cost {
        Some(c) if used => {
            let mut segs: Vec<String> = Vec::new();
            if req_count > 0 {
                let per = format_cost(c / req_count as f64);
                segs.push(match (is_turns, t.zh) {
                    (true, true) => format!("每轮 {per}"),
                    (false, true) => format!("每次请求 {per}"),
                    (true, false) => format!("{per}/turn"),
                    (false, false) => format!("{per}/req"),
                });
            }
            if p.unpriced_tokens > 0.0 {
                let tok = format_tokens_unit(p.unpriced_tokens, t.zh, token_unit);
                segs.push(if t.zh {
                    format!("{tok} 没有价格")
                } else {
                    format!("{tok} unpriced")
                });
            }
            if segs.is_empty() {
                t.tr("Estimated at API prices", "按 API 价格估算").into()
            } else {
                segs.join(" · ")
            }
        }
        _ if used => t
            .tr("No model used had a price", "用到的模型都没有价格")
            .into(),
        _ => t.tr("No usage", "无用量").into(),
    };
    let cost_bars = render_mini_bars(
        "live-usg-mini-cost",
        &bar_days,
        |d| d.parts.cost.unwrap_or(0.0),
        format_cost,
        t,
    );

    // 4. From cache card
    let cache_share = figures.cache_share;
    let cache_val = match cache_share {
        Some(s) => format!("{:.1}%", s * 100.0),
        None => "—".into(),
    };
    let (cache_line1, cache_line1_ok) = if cache_share.is_none() {
        (String::new(), false)
    } else if p.cache_saved > 0.0 {
        let saved = format_cost(p.cache_saved);
        (
            if t.zh {
                format!("按 API 价格节省 {saved}")
            } else {
                format!("{saved} saved at API prices")
            },
            true,
        )
    } else if p.cache_read > 0.0 {
        (
            t.tr("Nothing saved at API prices", "按 API 价格没有节省")
                .into(),
            false,
        )
    } else {
        (
            t.tr("Nothing read from cache", "没有从缓存读取").into(),
            false,
        )
    };
    let cache_line2 = if cache_share.is_some() {
        let rd = format_tokens_unit(p.cache_read, t.zh, token_unit);
        let wr = format_tokens_unit(p.cache_write, t.zh, token_unit);
        if t.zh {
            format!("读取 {rd} · 写入 {wr}")
        } else {
            format!("{rd} read · {wr} written")
        }
    } else {
        t.tr("No usage", "无用量").into()
    };

    div()
        .grid()
        .grid_cols(if narrow { 2 } else { 4 })
        .gap(px(12.0))
        .child(live_figure_card(
            "Activity01Icon",
            t.tr("Tokens", "Token"),
            caption.clone(),
            tok_val,
            tok_line1,
            false,
            tok_line2,
            tok_bars,
            t,
        ))
        .child(live_figure_card(
            "ArrowUpRight01Icon",
            if is_turns {
                t.tr("Turns", "轮数")
            } else {
                t.tr("Requests", "请求数")
            },
            caption.clone(),
            req_val,
            req_line1,
            false,
            req_line2,
            req_bars,
            t,
        ))
        .child(live_figure_card(
            "Coins01Icon",
            t.tr("Estimated cost", "估算费用"),
            caption,
            cost_val,
            cost_line1,
            false,
            cost_line2,
            cost_bars,
            t,
        ))
        .child(live_figure_card(
            "DatabaseIcon",
            t.tr("From cache", "来自缓存"),
            t.tr("Token mix", "Token 构成").to_string(),
            cache_val,
            cache_line1,
            cache_line1_ok,
            cache_line2,
            comp_bar,
            t,
        ))
}

fn format_versus_hint(
    snapshot: &UsageSnapshot,
    current: f64,
    previous: Option<f64>,
    t: Theme,
) -> String {
    if snapshot.compare_kind == "since" {
        let date = format_local_date(snapshot.compare_from);
        return if t.zh {
            format!("自 {date} 起")
        } else {
            format!("Since {date}")
        };
    }
    let Some(prev) = previous else {
        return String::new();
    };
    let days = ((snapshot.compare_to - snapshot.compare_from) as f64 / 86_400_000.0)
        .round()
        .max(1.0) as usize;
    if let Some(delta) = format_delta_pct(current, prev) {
        if snapshot.compare_kind == "sameTime" {
            if t.zh {
                format!("比昨天同一时间 {delta}")
            } else {
                format!("{delta} vs yesterday")
            }
        } else if t.zh {
            format!("比之前 {days} 天 {delta}")
        } else {
            format!("{delta} vs prior {days}d")
        }
    } else if snapshot.compare_kind == "sameTime" {
        t.tr("Nothing by this time yesterday", "昨天这个时候还没有用量")
            .into()
    } else if t.zh {
        format!("之前 {days} 天没有用量")
    } else {
        format!("Nothing in prior {days}d")
    }
}

/// 96 x 30 bars, earlier periods in a ghost gray and the latest in the first series color.
fn render_mini_bars(
    id: &'static str,
    days: &[&DayAggregate],
    value_of: impl Fn(&DayAggregate) -> f64,
    format: impl Fn(f64) -> String,
    t: Theme,
) -> Div {
    let values: Vec<f64> = days.iter().map(|d| value_of(d)).collect();
    let tips: Vec<SharedString> = days
        .iter()
        .zip(&values)
        .map(|(d, v)| format!("{} · {}", format_local_date(d.day_ms), format(*v)).into())
        .collect();
    let max_v = values.iter().copied().fold(0.0_f64, f64::max);
    let gap = match values.len() {
        0..=14 => 3.0,
        15..=40 => 1.0,
        _ => 0.5,
    };
    let last = values.len().saturating_sub(1);
    row()
        .w(px(96.0))
        .h(px(30.0))
        .items_end()
        .justify_end()
        .gap(px(gap))
        .children(values.iter().enumerate().map(|(i, v)| {
            let ratio = if max_v > 0.0 { (v / max_v) as f32 } else { 0.0 };
            let tip = tips[i].clone();
            div()
                .id((id, i))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .flex_1()
                .max_w(px(10.0))
                .min_w(px(0.5))
                .h(px((28.0 * ratio).max(2.0)))
                .rounded_t(px(2.0))
                .bg(if i == last {
                    t.c("series-1")
                } else {
                    t.c("usage-ghost")
                })
        }))
}

fn render_live_time_of_day_card(
    snapshot: &UsageSnapshot,
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
    token_unit: TokenUnit,
    t: Theme,
) -> Div {
    let tod = compute_time_of_day(&snapshot.summary, agent_filter, metric, scope);
    let total: f64 = tod.hours.iter().sum();
    let peak_hour = tod
        .hours
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .filter(|(_, v)| **v > 0.0)
        .map(|(i, _)| i);
    let in_band = |h: usize| {
        tod.peak_window
            .is_some_and(|(start, _)| (h + 24 - start) % 24 < 9)
    };
    let hour_text = |h: usize| format!("{h:02}:00");

    let clock_days = snapshot.clock_days();
    let (clock_from, clock_to) = snapshot.clock_span();
    let meta = if snapshot.hour_starts.is_some() || clock_days <= 90 {
        if t.zh {
            format!("近 {clock_days} 天")
        } else {
            format!("Last {clock_days} days")
        }
    } else {
        format!(
            "{} – {}",
            format_local_date(clock_from),
            format_local_date((clock_to - 1).max(clock_from))
        )
    };

    let body = if total <= 0.0 {
        row()
            .flex_1()
            .min_h(px(120.0))
            .justify_center()
            .text_size(px(13.0))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("No usage in this range.", "这段时间没有用量。"))
    } else {
        let bars = row()
            .flex_1()
            .min_h(px(96.0))
            .items_end()
            .border_b_1()
            .border_color(t.c("border-strong"))
            .children(tod.hours.iter().enumerate().map(|(h, v)| {
                let ratio = (v / tod.max_val).clamp(0.0, 1.0) as f32;
                let tip: SharedString = format!(
                    "{}–{} · {}",
                    hour_text(h),
                    hour_text((h + 1) % 24),
                    format_metric(*v, metric, t.zh, token_unit)
                )
                .into();
                div()
                    .id(("live-usg-tod", h))
                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_end()
                    .justify_center()
                    .when(in_band(h), |el| el.bg(t.c("usage-band")))
                    .child(
                        div()
                            .w_full()
                            .mx(px(1.5))
                            .h(gpui::relative(ratio.max(0.02)))
                            .rounded_t(px(3.0))
                            .bg(if peak_hour == Some(h) {
                                t.c("heat-hue")
                            } else {
                                t.c("usage-hour")
                            }),
                    )
            }));
        let axis = div()
            .relative()
            .h(px(18.0))
            .children([0usize, 6, 12, 18].map(|h| {
                div()
                    .absolute()
                    .left(gpui::relative(h as f32 / 24.0))
                    .top(px(4.0))
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .text_color(t.c("text-tertiary"))
                    .child(hour_text(h))
            }));
        col()
            .flex_1()
            .px(px(14.0))
            .pt(px(2.0))
            .child(bars)
            .child(axis)
    };

    let footer = (total > 0.0).then(|| {
        let quiet = tod
            .hours
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let fact = |label: &str, bold: String| {
            row().gap(px(4.0)).child(label.to_string()).child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("fill-ink"))
                    .child(bold),
            )
        };
        let mut f = row()
            .flex_wrap()
            .gap_x(px(14.0))
            .gap_y(px(4.0))
            .px(px(14.0))
            .pt(px(8.0))
            .pb(px(12.0))
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(t.c("text-tertiary"));
        if let Some(h) = peak_hour {
            f = f.child(fact(t.tr("Busiest", "最忙"), hour_text(h)));
        }
        if let Some((start, end)) = tod.peak_window {
            let share: f64 = (0..9).map(|k| tod.hours[(start + k) % 24]).sum::<f64>() / total;
            f = f.child(
                row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .size(px(10.0))
                            .rounded(px(3.0))
                            .bg(t.c("usage-band"))
                            .border_1()
                            .border_color(t.c("heat-hue").opacity(0.3)),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("fill-ink"))
                            .child(format!("{}–{}", hour_text(start), hour_text(end))),
                    )
                    .child(if t.zh {
                        format!("占 {:.0}%", share * 100.0)
                    } else {
                        format!("holds {:.0}%", share * 100.0)
                    }),
            );
        }
        f.child(fact(t.tr("Quietest", "最闲"), hour_text(quiet)))
    });

    well(t)
        .h_full()
        .child(card_head(t.tr("Time of day", "按小时的分布"), t).child(card_meta(meta, t)))
        .child(body)
        .when_some(footer, |el, f| el.child(f))
        .when(total <= 0.0, |el| el.pb(px(12.0)))
}

fn render_live_footnote(
    snapshot: &UsageSnapshot,
    figures: &FiguresSummary,
    token_unit: TokenUnit,
    t: Theme,
) -> Div {
    let mut left_parts: Vec<String> = Vec::new();
    if !snapshot.summary.prices_as_of.is_empty() {
        if t.zh {
            left_parts.push(format!(
                "费用按 {} 的 API 价格估算",
                snapshot.summary.prices_as_of
            ));
        } else {
            left_parts.push(format!(
                "Costs are estimates at API prices as of {}",
                snapshot.summary.prices_as_of
            ));
        }
    }
    if figures.parts.unpriced_tokens > 0.0 {
        let tok = format_tokens_unit(figures.parts.unpriced_tokens, t.zh, token_unit);
        if t.zh {
            left_parts.push(format!("{tok} token 没有价格，未计入"));
        } else {
            left_parts.push(format!("{tok} tokens without a price aren’t counted"));
        }
    }
    let mut right_parts: Vec<String> = Vec::new();
    let log_agents: Vec<String> = snapshot
        .summary
        .sources
        .iter()
        .filter(|(_, src)| src.as_str() == "log")
        .map(|(id, _)| display_agent_name(id, &snapshot.agent_names))
        .collect();
    let kettu_agents: Vec<String> = snapshot
        .summary
        .sources
        .iter()
        .filter(|(_, src)| src.as_str() == "kettu")
        .map(|(id, _)| display_agent_name(id, &snapshot.agent_names))
        .collect();
    if !log_agents.is_empty() {
        let joined = log_agents.join(if t.zh { "、" } else { ", " });
        if t.zh {
            right_parts.push(format!("{joined} 按自己的日志统计"));
        } else {
            right_parts.push(format!("{joined} from their own logs"));
        }
    }
    if !kettu_agents.is_empty() {
        let joined = kettu_agents.join(if t.zh { "、" } else { ", " });
        if t.zh {
            right_parts.push(format!("{joined} 按 Kettu 的记录统计"));
        } else {
            right_parts.push(format!("{joined} from Kettu’s record"));
        }
    }
    let zone = local_utc_offset_label(snapshot.today);
    right_parts.push(if t.zh {
        format!("时间按 {zone}")
    } else {
        format!("Times in {zone}")
    });

    let left_text = if left_parts.is_empty() {
        format!(
            "{} · {}",
            t.tr("Local host usage", "本机真实用量"),
            format_local_date(snapshot.generated_at)
        )
    } else {
        left_parts.join(" · ")
    };

    row()
        .flex_wrap()
        .justify_between()
        .gap_x(px(12.0))
        .gap_y(px(4.0))
        .text_size(px(11.5))
        .line_height(px(16.0))
        .text_color(t.c("text-tertiary"))
        .child(
            row()
                .gap(px(6.0))
                .child(icon("InformationCircleIcon", 13.0, t.c("text-tertiary")))
                .child(div().whitespace_normal().child(left_text)),
        )
        .child(div().whitespace_normal().child(right_parts.join(" · ")))
}

impl Workbench {
    fn render_live_first_run(&self, from_computer: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        col()
            .w_full()
            .items_center()
            .mt(px(12.0))
            .px(px(24.0))
            .py(px(48.0))
            .rounded(px(12.0))
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(0.), t.c("border-subtle"))
                    .spread_radius(px(0.5))
                    .inset(),
            ])
            .bg(t.c("shell-frame"))
            .text_size(px(13.0))
            .line_height(px(20.0))
            .text_center()
            .child(
                row()
                    .justify_center()
                    .size(px(42.0))
                    .rounded(px(11.0))
                    .bg(t.c("shell-chip"))
                    .child(icon("ChartLineData01Icon", 18.0, t.c("shell-muted"))),
            )
            .child(
                div()
                    .mt(px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("No usage yet", "还没有用量")),
            )
            .child(
                div()
                    .mt(px(4.0))
                    .w_full()
                    .max_w(px(if t.zh { 29.0 * 13.0 } else { 440.0 }))
                    .whitespace_normal()
                    .text_color(t.c("shell-muted"))
                    .child(if from_computer {
                        t.tr(
                            "Kettu counts the tokens of every turn it runs from now on.",
                            "从现在起，Kettu 会记下它运行的每一轮对话的 token。",
                        )
                    } else {
                        t.tr(
                            "Kettu counts the tokens of every turn it runs from now on. To include earlier use and work outside Kettu, read this computer’s agent logs.",
                            "从现在起，Kettu 会记下它运行的每一轮对话的 token。要算上安装前和在终端里的使用，可以从本机的智能体日志统计。",
                        )
                    }),
            )
            .when(!from_computer, |el| {
                el.child(
                    div().mt(px(16.0)).child(
                        action_btn(
                            "live-usage-first-run-computer",
                            Some("DatabaseIcon"),
                            t.tr("Count usage on this computer", "统计本机用量"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.enable_usage_from_computer(cx);
                        })),
                    ),
                )
            })
            .when(from_computer, |el| {
                el.child(
                    div().mt(px(14.0)).child(
                        action_btn(
                            "live-usage-first-run-sync",
                            Some("RefreshIcon"),
                            t.tr("Sync now", "立即同步"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.live_usage.is_loading() {
                                this.request_live_usage(true, cx);
                            }
                        })),
                    ),
                )
            })
    }
}

fn render_live_import_progress(
    scan: &ScanProgress,
    found_agents: &[String],
    earliest: Option<i64>,
    agent_names: &std::collections::BTreeMap<String, String>,
    alone: bool,
    t: Theme,
) -> Div {
    let share = if scan.bytes > 0 {
        (scan.done_bytes as f32 / scan.bytes as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let headline = if t.zh {
        format!(
            "正在读取智能体的日志：{} / {}",
            format_bytes_compact(scan.done_bytes),
            format_bytes_compact(scan.bytes)
        )
    } else {
        format!(
            "Reading the agents’ logs: {} of {}",
            format_bytes_compact(scan.done_bytes),
            format_bytes_compact(scan.bytes)
        )
    };
    let note: Option<String> = alone.then(|| {
        if found_agents.is_empty() {
            t.tr(
                "The page fills in when the logs are read.",
                "日志读完后，页面就会填满。",
            )
            .to_string()
        } else {
            let names: Vec<String> = found_agents
                .iter()
                .map(|id| display_agent_name(id, agent_names))
                .collect();
            let joined = names.join(", ");
            if let Some(since) = earliest {
                let date = format_local_date(since);
                if t.zh {
                    format!("{joined}，{date} 以来的日志。读完后页面就会填满。")
                } else {
                    format!("{joined}, since {date}. The page fills in when the logs are read.")
                }
            } else if t.zh {
                format!("{joined}。日志读完后，页面就会填满。")
            } else {
                format!("{joined}. The page fills in when the logs are read.")
            }
        }
    });

    well(t)
        .p(px(16.0))
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(headline),
        )
        .child(
            row()
                .w_full()
                .h(px(6.0))
                .rounded(px(3.0))
                .bg(t.c("bg-subtle"))
                .overflow_hidden()
                .child(div().w(gpui::relative(share)).h_full().bg(t.c("series-1"))),
        )
        .when_some(note, |el, text| {
            el.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(text),
            )
        })
}

fn render_live_loading_skeleton(narrow: bool, t: Theme) -> Div {
    let bone = |w: f32, h: f32| {
        div()
            .w(px(w))
            .h(px(h))
            .rounded(px(4.0))
            .bg(t.c("bg-subtle"))
    };
    let card_well = |h: f32| {
        well(t)
            .h(px(h))
            .p(px(16.0))
            .gap(px(10.0))
            .child(bone(96.0, 12.0))
            .child(bone(140.0, 20.0))
    };
    let figs = div()
        .grid()
        .grid_cols(if narrow { 2 } else { 4 })
        .gap(px(12.0))
        .children((0..4).map(|_| card_well(108.0)));
    let charts = if narrow {
        col()
            .gap(px(12.0))
            .child(card_well(220.0))
            .child(card_well(220.0))
    } else {
        row()
            .gap(px(12.0))
            .child(div().flex_1().min_w_0().child(card_well(220.0)))
            .child(div().w(px(384.0)).flex_none().child(card_well(220.0)))
    };
    col().gap(px(12.0)).child(figs).child(charts)
}

#[allow(clippy::too_many_arguments)]
fn live_figure_card(
    icon_name: &'static str,
    label: &'static str,
    caption: String,
    value: String,
    line1: String,
    line1_ok: bool,
    line2: String,
    chart: Div,
    t: Theme,
) -> Div {
    let none = value == "—";
    well(t)
        .min_w_0()
        .pt(px(11.0))
        .px(px(14.0))
        .pb(px(12.0))
        .child(
            row()
                .h(px(18.0))
                .gap(px(6.0))
                .child(icon(icon_name, 13.0, t.c("text-tertiary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .child(label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary").opacity(0.8))
                        .child(caption),
                ),
        )
        .child(
            row()
                .mt(px(5.0))
                .items_end()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(26.0))
                        .line_height(px(30.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if none {
                            t.c("text-tertiary")
                        } else {
                            t.c("text-primary")
                        })
                        .child(value),
                )
                .child(chart.flex_none()),
        )
        .child(
            div()
                .mt(px(6.0))
                .h(px(16.0))
                .truncate()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(if line1_ok {
                    t.c("limit-ok")
                } else {
                    t.c("text-secondary")
                })
                .child(line1),
        )
        .child(
            div()
                .mt(px(2.0))
                .h(px(16.0))
                .truncate()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(t.c("text-tertiary"))
                .child(line2),
        )
}

fn drill_tag(id: &'static str, kind: &'static str, value: String, t: Theme) -> gpui::Stateful<Div> {
    let accent = t.c("accent");
    row()
        .id(id)
        .h(px(24.0))
        .pl(px(8.0))
        .pr(px(7.0))
        .gap(px(5.0))
        .rounded(px(6.0))
        .bg(accent.opacity(if t.dark { 0.16 } else { 0.08 }))
        .border_1()
        .border_color(accent.opacity(0.24))
        .cursor_pointer()
        .hover(move |s| {
            s.bg(accent.opacity(0.16))
                .border_color(accent.opacity(0.36))
        })
        .child(icon("FilterIcon", 12.0, accent))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(kind),
        )
        .child(
            div()
                .max_w(px(220.0))
                .truncate()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(value),
        )
        .child(icon("Cancel01Icon", 12.0, t.c("text-tertiary")))
}

/// A header menu button: icon, label and chevron on a raised card.
fn picker_btn(
    id: &'static str,
    icon_name: &'static str,
    label: SharedString,
    t: Theme,
) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .h(px(28.0))
        .pl(px(9.0))
        .pr(px(8.0))
        .gap(px(6.0))
        .rounded(px(6.0))
        .bg(t.c("bg-surface"))
        .shadow(card_shadow(t))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-raised")))
        .child(icon(icon_name, 14.0, t.c("text-tertiary")))
        .child(
            div()
                .max_w(px(180.0))
                .truncate()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("fill-ink"))
                .child(label),
        )
        .child(icon("ArrowDown01Icon", 13.0, t.c("text-tertiary")))
}

fn format_metric(value: f64, metric: LiveMetric, zh: bool, unit: TokenUnit) -> String {
    match metric {
        LiveMetric::Tokens => format_tokens_unit(value, zh, unit),
        LiveMetric::Requests => format_count_compact(value.round().max(0.0) as u64),
        LiveMetric::Cost => format_cost(value),
    }
}

/// Usage cards are flat wells: no border or shadow, as on the web page.
fn well(t: Theme) -> Div {
    col().rounded(px(12.0)).bg(t.c("usage-well"))
}

/// Card title row: 40 high, 14 side padding.
fn card_head(title: impl IntoElement, t: Theme) -> Div {
    row().min_h(px(40.0)).px(px(14.0)).gap(px(8.0)).child(
        div()
            .flex_none()
            .text_size(px(13.0))
            .line_height(px(18.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("fill-ink"))
            .child(title),
    )
}

fn card_meta(text: impl Into<SharedString>, t: Theme) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(t.c("text-tertiary"))
        .child(text.into())
}

/// A tidy axis step: 1, 2, 2.5 or 5 times a power of ten.
fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let pow = 10f64.powf(raw.log10().floor());
    let f = raw / pow;
    let m = if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 2.5 {
        2.5
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    };
    m * pow
}

/// The average key: a short dashed rule.
fn dash_key(t: Theme) -> Div {
    let color = t.c("fill-ink").opacity(0.55);
    div().w(px(12.0)).h(px(2.0)).child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let y = px_val(bounds.origin.y) + 1.0;
                let x = px_val(bounds.origin.x);
                let mut b = PathBuilder::stroke(px(1.6)).dash_array(&[px(4.0), px(3.0)]);
                b.move_to(point(px(x), px(y)));
                b.line_to(point(px(x + 12.0), px(y)));
                if let Ok(path) = b.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

const PLOT_LEFT: f32 = 40.0;
const PLOT_TOP: f32 = 22.0;
const PLOT_BOTTOM: f32 = 20.0;
const PLOT_H: f32 = 240.0;

/// Stacked bars over a y axis with two or three tidy gridlines, as on the web page.
#[allow(clippy::too_many_arguments)]
fn render_trend_plot(
    snapshot: &UsageSnapshot,
    bars: &[TrendBucket],
    shown_agents: &[String],
    max_val: f64,
    avg: f64,
    has_hour_avg: bool,
    metric: LiveMetric,
    unit: TrendUnit,
    token_unit: TokenUnit,
    now: i64,
    t: Theme,
) -> Div {
    let step = nice_step(max_val / 2.0);
    let axis_max = (max_val / step).ceil().max(1.0) * step;
    let draw_h = PLOT_H - PLOT_TOP - PLOT_BOTTOM;
    let y_of = move |v: f64| PLOT_TOP + draw_h * (1.0 - (v / axis_max) as f32);

    let mut plot = div()
        .relative()
        .h(px(PLOT_H))
        .mx(px(14.0))
        .mt(px(4.0))
        .mb(px(8.0));

    let mut tick = 0.0;
    while tick <= axis_max + step * 0.01 {
        let y = y_of(tick);
        let line = if tick == 0.0 {
            t.c("border-strong")
        } else {
            t.c("border-subtle")
        };
        plot = plot
            .child(
                div()
                    .absolute()
                    .left(px(PLOT_LEFT))
                    .right_0()
                    .top(px(y))
                    .h(px(1.0))
                    .bg(line),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .w(px(PLOT_LEFT - 8.0))
                    .top(px(y - 7.0))
                    .text_right()
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if tick == 0.0 {
                        "0".into()
                    } else {
                        format_metric(tick, metric, t.zh, token_unit)
                    }),
            );
        tick += step;
    }

    let stack_total = |b: &TrendBucket| -> f64 {
        if b.future {
            0.0
        } else {
            shown_agents
                .iter()
                .map(|a| b.by_agent.get(a).copied().unwrap_or(0.0))
                .sum()
        }
    };
    let peak_idx = bars
        .iter()
        .enumerate()
        .filter(|(_, b)| !b.future && stack_total(b) > 0.0)
        .max_by(|a, b| stack_total(a.1).total_cmp(&stack_total(b.1)))
        .map(|(i, _)| i);
    let label_stride = if unit == TrendUnit::Hour {
        3
    } else {
        (bars.len() / 7).max(1)
    };
    let last_idx = bars.len().saturating_sub(1);
    let ratio = if matches!(unit, TrendUnit::Hour) {
        0.64
    } else {
        0.7
    };

    let mut slots = row()
        .absolute()
        .left(px(PLOT_LEFT))
        .right_0()
        .top_0()
        .bottom_0();
    for (i, bucket) in bars.iter().enumerate() {
        let mut stack = col()
            .w(gpui::relative(ratio))
            .max_w(px(22.0))
            .min_w(px(1.5))
            .gap(px(1.5));
        let mut first = true;
        if !bucket.future {
            for agent_id in snapshot.summary.agents.iter().rev() {
                if !shown_agents.contains(agent_id) {
                    continue;
                }
                let v = bucket.by_agent.get(agent_id).copied().unwrap_or(0.0);
                if v <= 0.0 {
                    continue;
                }
                let h = (draw_h * (v / axis_max) as f32).max(0.8);
                stack = stack.child(
                    div()
                        .w_full()
                        .h(px(h))
                        .when(first, |el| el.rounded_t(px(3.0)))
                        .bg(agent_series_color(agent_id, &snapshot.summary.agents, t)),
                );
                first = false;
            }
        }
        let shown_val = stack_total(bucket);
        let show_label = if unit == TrendUnit::Hour {
            i % label_stride == 0
        } else {
            i == last_idx || (i % label_stride == 0 && last_idx - i >= label_stride.div_ceil(2))
        };
        let is_today_end =
            unit == TrendUnit::Day && i == last_idx && bucket.from_ms == snapshot.today;
        let label = if is_today_end {
            t.tr("Today", "今天").to_string()
        } else {
            bucket.label.clone()
        };
        let tip: SharedString =
            trend_tip(snapshot, bucket, shown_agents, metric, token_unit, t).into();
        let avg_line_y = if has_hour_avg {
            bucket.hour_avg.filter(|&v| v > 0.0).map(y_of)
        } else {
            None
        };
        let is_now_slot = unit == TrendUnit::Hour && bucket.from_ms <= now && now < bucket.to_ms;
        slots = slots.child(
            div()
                .id(("live-usg-trd-slot", i))
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .when(bucket.weekend, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(PLOT_TOP - 4.0))
                            .bottom(px(PLOT_BOTTOM))
                            .bg(t.c("usage-weekend")),
                    )
                })
                .when(
                    !bucket.future && (shown_val > 0.0 || bucket.hour_avg.is_some()),
                    |el| {
                        el.hover(|s| s.bg(t.c("bg-hover")))
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    },
                )
                .when_some(avg_line_y, |el, ay| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(2.0))
                            .right(px(2.0))
                            .top(px(ay))
                            .h(px(1.5))
                            .bg(t.c("fill-ink").opacity(0.48)),
                    )
                })
                .when(is_now_slot, |el| {
                    let frac = ((now - bucket.from_ms) as f32
                        / (bucket.to_ms - bucket.from_ms).max(1) as f32)
                        .clamp(0.0, 1.0);
                    el.child(
                        div()
                            .absolute()
                            .left(gpui::relative(frac))
                            .top(px(PLOT_TOP - 4.0))
                            .bottom(px(PLOT_BOTTOM))
                            .w(px(1.0))
                            .bg(t.c("accent").opacity(0.65)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(gpui::relative(frac))
                            .top(px(PLOT_TOP - 16.0))
                            .ml(px(-14.0))
                            .text_size(px(10.0))
                            .text_color(t.c("accent"))
                            .child(t.tr("Now", "现在")),
                    )
                })
                .child(
                    col()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(PLOT_BOTTOM))
                        .items_center()
                        .when(peak_idx == Some(i), |el| {
                            el.child(
                                div()
                                    .mb(px(4.0))
                                    .whitespace_nowrap()
                                    .text_size(px(11.0))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("fill-ink"))
                                    .child(format_metric(shown_val, metric, t.zh, token_unit)),
                            )
                        })
                        .child(stack),
                )
                .when(show_label, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(-30.0))
                            .right(px(-30.0))
                            .bottom_0()
                            .h(px(16.0))
                            .text_center()
                            .whitespace_nowrap()
                            .text_size(px(11.0))
                            .line_height(px(16.0))
                            .text_color(if is_today_end {
                                t.c("fill-ink")
                            } else {
                                t.c("text-tertiary")
                            })
                            .child(label),
                    )
                }),
        );
    }
    plot = plot.child(slots);

    if !has_hour_avg && avg > 0.0 {
        let y = y_of(avg);
        let color = t.c("fill-ink").opacity(0.5);
        plot = plot.child(
            div()
                .absolute()
                .left(px(PLOT_LEFT))
                .right_0()
                .top(px(y - 1.0))
                .h(px(2.0))
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let x = px_val(bounds.origin.x);
                            let y = px_val(bounds.origin.y) + 1.0;
                            let w = px_val(bounds.size.width);
                            let mut b =
                                PathBuilder::stroke(px(1.4)).dash_array(&[px(4.0), px(3.0)]);
                            b.move_to(point(px(x), px(y)));
                            b.line_to(point(px(x + w), px(y)));
                            if let Ok(path) = b.build() {
                                window.paint_path(path, color);
                            }
                        },
                    )
                    .size_full(),
                ),
        );
    }
    plot
}

/// "11/17 · Claude Code 7.2K · Codex 3.6K · Total 10.8K"
fn trend_tip(
    snapshot: &UsageSnapshot,
    bucket: &TrendBucket,
    shown_agents: &[String],
    metric: LiveMetric,
    token_unit: TokenUnit,
    t: Theme,
) -> String {
    let mut parts = vec![bucket.label.clone()];
    let shown: Vec<(&String, f64)> = snapshot
        .summary
        .agents
        .iter()
        .filter(|a| shown_agents.contains(a))
        .filter_map(|a| bucket.by_agent.get(a).map(|v| (a, *v)))
        .filter(|(_, v)| *v > 0.0)
        .collect();
    let total: f64 = shown.iter().map(|(_, v)| *v).sum();
    for (agent, v) in &shown {
        parts.push(format!(
            "{} {}",
            display_agent_name(agent, &snapshot.agent_names),
            format_metric(*v, metric, t.zh, token_unit)
        ));
    }
    if shown.len() > 1 {
        parts.push(format!(
            "{} {}",
            t.tr("Total", "合计"),
            format_metric(total, metric, t.zh, token_unit)
        ));
    } else if shown.is_empty() {
        parts.push(t.tr("No usage", "无用量").into());
    }
    if let Some(havg) = bucket.hour_avg
        && havg > 0.0
    {
        parts.push(format!(
            "{} {}",
            t.tr("30d avg", "30 天平均"),
            format_metric(havg, metric, t.zh, token_unit)
        ));
    }
    parts.join(" · ")
}

/// "Busiest 11/17 · 2 of 3 days active · 5.4K/day", with weekend key or above-30d-avg count.
fn trend_footer(
    bars: &[TrendBucket],
    avg: f64,
    has_hour_avg: bool,
    metric: LiveMetric,
    unit: TrendUnit,
    token_unit: TokenUnit,
    t: Theme,
) -> Option<Div> {
    let past: Vec<&TrendBucket> = bars.iter().filter(|b| !b.future).collect();
    let busiest = past
        .iter()
        .copied()
        .filter(|b| b.total > 0.0)
        .max_by(|a, b| a.total.total_cmp(&b.total))?;
    let active = past.iter().filter(|b| b.total > 0.0).count();
    let bold = |text: String| {
        div()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("fill-ink"))
            .child(text)
    };
    let period = match (unit, t.zh) {
        (TrendUnit::Hour, false) => "hours",
        (TrendUnit::Day, false) => "days",
        (TrendUnit::Week, false) => "weeks",
        (TrendUnit::Month, false) => "months",
        (TrendUnit::Hour, true) => "小时",
        (TrendUnit::Day, true) => "天",
        (TrendUnit::Week, true) => "周",
        (TrendUnit::Month, true) => "月",
    };
    let active_text = if t.zh {
        format!("{} {period}中有 {active} {period}有用量", past.len())
    } else {
        format!("{active} of {} {period} active", past.len())
    };
    let per_text: Option<String> = (avg > 0.0).then(|| {
        let v = format_metric(avg, metric, t.zh, token_unit);
        match (unit, t.zh) {
            (TrendUnit::Hour, true) => format!("每小时 {v}"),
            (TrendUnit::Day, true) => format!("每天 {v}"),
            (TrendUnit::Week, true) => format!("每周 {v}"),
            (TrendUnit::Month, true) => format!("每月 {v}"),
            (TrendUnit::Hour, false) => format!("{v}/hr"),
            (TrendUnit::Day, false) => format!("{v}/day"),
            (TrendUnit::Week, false) => format!("{v}/wk"),
            (TrendUnit::Month, false) => format!("{v}/mo"),
        }
    });
    let above_text: Option<String> = has_hour_avg.then(|| {
        let above = past
            .iter()
            .filter(|b| b.total > 0.0 && b.total > b.hour_avg.unwrap_or(0.0))
            .count();
        if t.zh {
            format!("{above} 小时高于 30 天平均")
        } else {
            format!("{above} hrs above 30d avg")
        }
    });
    Some(
        row()
            .flex_wrap()
            .gap_x(px(14.0))
            .gap_y(px(4.0))
            .px(px(14.0))
            .pt(px(8.0))
            .pb(px(12.0))
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(t.c("text-tertiary"))
            .child(
                row()
                    .gap(px(4.0))
                    .child(t.tr("Busiest", "最忙"))
                    .child(bold(format!(
                        "{} · {}",
                        busiest.label,
                        format_metric(busiest.total, metric, t.zh, token_unit)
                    ))),
            )
            .child(active_text)
            .when_some(per_text, |el, txt| el.child(txt))
            .when_some(above_text, |el, txt| el.child(txt))
            .when(
                unit == TrendUnit::Day && bars.iter().any(|b| b.weekend),
                |el| {
                    el.child(
                        row()
                            .ml_auto()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(10.0))
                                    .rounded(px(3.0))
                                    .bg(t.c("usage-weekend"))
                                    .border_1()
                                    .border_color(t.c("border-strong")),
                            )
                            .child(t.tr("Weekend", "周末")),
                    )
                },
            ),
    )
}

#[cfg(test)]
mod usage_view_tests {
    use super::{full_width_cards, nice_step, plan_pools};
    use crate::usage_live::{PlanCard, PlanLimit};

    fn card(pools: &[Option<&str>]) -> PlanCard {
        PlanCard {
            id: "a".into(),
            agent_id: "a".into(),
            harness_id: "antigravity".into(),
            agent_name: Some("A".into()),
            name: "A".into(),
            tier: None,
            limits: pools
                .iter()
                .map(|p| PlanLimit {
                    window: "five_hour_x".into(),
                    label: "5-hour".into(),
                    state: "ok".into(),
                    used_percent: Some(10.0),
                    resets_at: None,
                    observed_at: 0,
                    pool: p.map(str::to_owned),
                    amount: None,
                    ..Default::default()
                })
                .collect(),
            balances: Vec::new(),
        }
    }

    #[test]
    fn plan_pools_group_in_first_seen_order() {
        let pools = plan_pools(&card(&[
            Some("Gemini"),
            Some("Claude & GPT"),
            Some("Gemini"),
        ]));
        assert_eq!(
            pools,
            Some(vec![
                ("Gemini".into(), vec![0, 2]),
                ("Claude & GPT".into(), vec![1])
            ])
        );
        assert_eq!(plan_pools(&card(&[Some("Gemini"), Some("Gemini")])), None);
        assert_eq!(plan_pools(&card(&[Some("Gemini"), None])), None);
    }

    #[test]
    fn lone_and_pooled_cards_span_the_row() {
        let pooled = card(&[Some("Gemini"), Some("Claude & GPT")]);
        let single = card(&[None]);
        assert_eq!(full_width_cards(&[&pooled, &single]), [true, true]);
        assert_eq!(full_width_cards(&[&single, &single]), [false, false]);
        assert_eq!(
            full_width_cards(&[&single, &pooled, &single]),
            [true, true, true]
        );
        assert_eq!(
            full_width_cards(&[&single, &single, &single]),
            [false, false, true]
        );
    }

    #[test]
    fn nice_step_rounds_up_to_tidy_values() {
        assert_eq!(nice_step(0.0), 1.0);
        assert_eq!(nice_step(3.0), 5.0);
        assert_eq!(nice_step(2_700.0), 5_000.0);
        assert_eq!(nice_step(1_800.0), 2_000.0);
        assert_eq!(nice_step(0.24), 0.25);
    }
}
