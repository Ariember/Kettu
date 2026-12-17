//! Real local-host usage dashboard rendered in GPUI `--live` mode.
//! Never synthesizes placeholder figures when data is empty, loading or failed.
use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    AnyElement, Div, FontWeight, Hsla, LineCap, PathBuilder, SharedString, div, point, prelude::*,
    px,
};
use gpui_component::scroll::ScrollableElement as _;
use time::OffsetDateTime;

use super::{BreakdownDim, LimitView, USAGE_SIDE};
use crate::{
    Workbench,
    host::live as host_live,
    pages::kit::{
        action_btn, chip_btn, mix, pill_badge, px_val, seg_btn, seg_track, status_dot,
        stroke_arc_path, surface_card,
    },
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
    usage_live::{
        DayAggregate, FiguresSummary, LiveBreakdownDim, LiveMetric, LiveRange, LiveScope, PlanCard,
        ScanProgress, TrendBucket, TrendUnit, UsageSnapshot, aggregate_days, compute_breakdown,
        compute_figures, compute_heatmap, compute_time_of_day, compute_trend, display_agent_name,
        format_bytes_compact, format_cost, format_count_compact, format_delta_pct,
        format_local_date, format_reset_relative, format_tokens_compact, live_agent_mark,
        usage_error_label,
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

        let t = self.theme;
        let container_width = width - SCROLLBAR_WIDTH;
        let narrow = container_width <= 940.0;
        let small = container_width < 680.0;
        let limits_narrow = container_width <= 600.0;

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
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(false, cx))
                .child(self.render_live_plan_limits(&[], limits_narrow, cx))
                .child(self.render_live_notice_card(
                    t.tr("The usage could not be read", "无法读取用量"),
                    t.tr(
                        "The usage database cannot be read. Restart Kettu to recover.",
                        "无法读取用量数据库，请重启 Kettu 后重试。",
                    ),
                    Some(("live-usage-retry-unavail", t.tr("Retry", "重试"), false)),
                    cx,
                ));
            return page
                .id("live-usage-unavailable")
                .overflow_y_scrollbar()
                .child(content)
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

        if empty {
            let empty_body = if let Some(scan) = active_scan {
                render_live_import_progress(
                    scan,
                    &status.found_agents,
                    status.log_earliest,
                    &snapshot.agent_names,
                    true,
                    t,
                )
            } else {
                render_live_first_run(status.from_computer, t)
            };
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(self.live_usage.is_loading(), cx))
                .when_some(self.live_usage.error.as_deref(), |el, code| {
                    el.child(self.render_live_notice_card(
                        t.tr("The usage could not be read", "无法读取用量"),
                        usage_error_label(code, t),
                        Some(("live-usage-retry-empty", t.tr("Retry", "重试"), false)),
                        cx,
                    ))
                })
                .child(self.render_live_plan_limits(&snapshot.limits, limits_narrow, cx))
                .child(empty_body);
            return page
                .id("live-usage-empty")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        let agent_flt = self.live_usage.agent_filter.as_deref();
        let metric = self.live_usage.metric;
        let scope = self.live_usage.scope;
        let days = aggregate_days(&snapshot.summary, &snapshot.starts, agent_flt);
        let figures = compute_figures(&days, snapshot.range_from, snapshot.range_to);
        let before_figures = compute_previous_figures(snapshot, &days, agent_flt);
        let (trend_unit, trend_bars, trend_avg) =
            compute_trend(snapshot, &days, agent_flt, metric, scope);

        let header = self.render_live_header(snapshot, status.from_computer, cx);
        let plan_limits = self.render_live_plan_limits(&snapshot.limits, limits_narrow, cx);
        let figures_grid = render_live_figures(
            snapshot,
            &figures,
            before_figures.as_ref(),
            &trend_bars,
            scope,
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
            cx,
        );
        let breakdown_card = self.render_live_breakdown_card(snapshot, &figures, metric, scope, cx);
        let charts_row = if narrow {
            col().gap(px(12.0)).child(trend_card).child(breakdown_card)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(trend_card))
                .child(div().w(px(384.0)).flex_none().child(breakdown_card))
        };

        let activity_card = self.render_live_activity_card(snapshot, &days, small, cx);
        let tod_card = render_live_time_of_day_card(snapshot, agent_flt, metric, scope, t);
        let activity_row = if narrow {
            col().gap(px(12.0)).child(activity_card).child(tod_card)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(activity_card))
                .child(div().w(px(384.0)).flex_none().child(tod_card))
        };

        let footnote = render_live_footnote(snapshot, &figures, t);

        let mut stack = col()
            .w_full()
            .max_w(px(1200.0))
            .mx_auto()
            .gap(px(12.0))
            .child(header);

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
            .child(plan_limits)
            .child(figures_grid)
            .child(charts_row)
            .child(activity_row)
            .child(footnote);

        page.id("live-usage-main-scroll")
            .overflow_y_scrollbar()
            .child(stack)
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

    fn render_live_header(
        &self,
        snapshot: &UsageSnapshot,
        from_computer: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let range = self.live_usage.range;
        let metric = self.live_usage.metric;
        let scope = self.live_usage.scope;
        let loading = self.live_usage.is_loading();
        let syncing = self.live_usage.is_syncing();
        let agent_flt = self.live_usage.agent_filter.as_deref();
        let model_flt = self.live_usage.model_filter.as_deref();
        let proj_flt = self.live_usage.project_filter.as_deref();

        let mut top_right = row().flex_wrap().gap(px(8.0));
        if from_computer {
            top_right = top_right.child(
                seg_track(t)
                    .child(
                        seg_btn(
                            "live-usg-scope-comp",
                            t.tr("Logs + Kettu", "日志 + Kettu"),
                            None,
                            scope == LiveScope::Computer,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.live_usage.scope != LiveScope::Computer {
                                this.live_usage.scope = LiveScope::Computer;
                                this.request_live_usage(false, cx);
                            }
                        })),
                    )
                    .child(
                        seg_btn(
                            "live-usg-scope-kettu",
                            t.tr("Kettu only", "仅 Kettu"),
                            None,
                            scope == LiveScope::Kettu,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.live_usage.scope != LiveScope::Kettu {
                                this.live_usage.scope = LiveScope::Kettu;
                                this.request_live_usage(false, cx);
                            }
                        })),
                    ),
            );
        }

        let sync_label = if syncing {
            t.tr("Syncing…", "同步中…")
        } else if from_computer {
            t.tr("Sync now", "立即同步")
        } else {
            t.tr("Refresh", "刷新")
        };
        top_right = top_right.child(
            action_btn(
                "live-usg-refresh",
                Some("RefreshIcon"),
                sync_label,
                false,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.live_usage.is_loading() {
                    this.request_live_usage(true, cx);
                }
            })),
        );

        let top_bar = row()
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
                            t.tr("Updating…", "更新中…"),
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ))
                    }),
            )
            .child(top_right);

        // Agent filter chips built strictly from actual agents in summary.agents.
        let mut filters = row().flex_wrap().gap(px(6.0)).child(
            chip_btn(
                "live-usg-ag-all",
                t.tr("All agents", "全部智能体"),
                agent_flt.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_usage.agent_filter = None;
                cx.notify();
            })),
        );

        for (ag_i, agent_id) in snapshot.summary.agents.iter().enumerate() {
            let id_owned = agent_id.clone();
            let label = display_agent_name(agent_id, &snapshot.agent_names);
            let active = agent_flt == Some(agent_id.as_str());
            filters = filters.child(chip_btn(("live-usg-ag", ag_i), label, active, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.live_usage.agent_filter =
                        if this.live_usage.agent_filter.as_deref() == Some(id_owned.as_str()) {
                            None
                        } else {
                            Some(id_owned.clone())
                        };
                    cx.notify();
                }),
            ));
        }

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
                    t.tr("Est. cost", "估算费用"),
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
                            this.request_live_usage(false, cx);
                        }
                    }),
                ),
            );
        }

        let toolbar = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(filters)
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(metric_seg)
                    .child(range_seg),
            );

        let mut wrap = col().gap(px(6.0)).child(top_bar).child(toolbar);

        if agent_flt.is_some() || model_flt.is_some() || proj_flt.is_some() {
            let mut tags =
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(icon("FilterIcon", 12.0, t.c("info")));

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
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-selected"))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .child(tags)
                    .child(
                        div()
                            .id("live-usg-clear-all")
                            .cursor_pointer()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("info"))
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
                            .child(t.tr("Clear filters", "清除筛选")),
                    ),
            );
        }

        wrap
    }

    fn render_live_plan_limits(
        &self,
        cards: &[PlanCard],
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let valid_cards: Vec<&PlanCard> = cards.iter().filter(|c| !c.limits.is_empty()).collect();
        if valid_cards.is_empty() {
            return col()
                .w_full()
                .gap(px(8.0))
                .child(
                    row()
                        .mt(px(2.0))
                        .h(px(24.0))
                        .text_size(px(t.ui))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Plan limits", "套餐限额")),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(16.0))
                        .py(px(14.0))
                        .rounded(px(12.0))
                        .bg(t.c("usage-well"))
                        .text_size(px(t.ui))
                        .line_height(px(t.ui * 1.4))
                        .text_color(t.c("shell-muted"))
                        .whitespace_normal()
                        .child(t.tr(
                            "No agent has reported plan limits yet. Accounts signed in with a Claude or ChatGPT subscription show here.",
                            "还没有智能体报告套餐限额。用 Claude 或 ChatGPT 订阅登录的账号会显示在这里。",
                        )),
                );
        }

        let view = if self.settings.usage_show_left {
            LimitView::Left
        } else {
            LimitView::Used
        };
        let now = now_ms();
        let count_note: SharedString = if t.zh {
            format!("{} 个账号", valid_cards.len()).into()
        } else if valid_cards.len() == 1 {
            "1 account".into()
        } else {
            format!("{} accounts", valid_cards.len()).into()
        };

        let head = row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Plan limits", "套餐限额")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(t.c("text-tertiary"))
                            .child(count_note),
                    ),
            )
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_limit_display(false);
                            this.sync_live_settings(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "live-usg-lim-left",
                            t.tr("Left", "剩余"),
                            None,
                            view == LimitView::Left,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_limit_display(true);
                            this.sync_live_settings(cx);
                            cx.notify();
                        })),
                    ),
            );

        let cols = if narrow || valid_cards.len() == 1 {
            1
        } else {
            2
        };
        let grid = div().grid().grid_cols(cols).gap(px(12.0)).children(
            valid_cards
                .into_iter()
                .map(|card| render_live_plan_card(card, view, now, t)),
        );

        surface_card(t)
            .p(px(15.0))
            .gap(px(12.0))
            .child(head)
            .child(grid)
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
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let agent_flt = self.live_usage.agent_filter.as_deref();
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
                    .any(|b| b.by_agent.get(*id).copied().unwrap_or(0.0) > 0.0)
            })
            .cloned()
            .collect();

        let legend =
            row()
                .flex_wrap()
                .gap(px(10.0))
                .children(active_agents.iter().enumerate().map(|(leg_i, agent_id)| {
                    let id_owned = agent_id.clone();
                    let color = agent_series_color(agent_id, &snapshot.summary.agents, t);
                    let lbl = display_agent_name(agent_id, &snapshot.agent_names);
                    let dimmed = agent_flt.is_some_and(|f| f != agent_id.as_str());
                    row()
                        .id(("live-usg-trd-leg", leg_i))
                        .gap(px(5.0))
                        .cursor_pointer()
                        .opacity(if dimmed { 0.4 } else { 1.0 })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_usage.agent_filter =
                                if this.live_usage.agent_filter.as_deref()
                                    == Some(id_owned.as_str())
                                {
                                    None
                                } else {
                                    Some(id_owned.clone())
                                };
                            cx.notify();
                        }))
                        .child(status_dot(color, 7.5))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .text_color(t.c("text-secondary"))
                                .child(lbl),
                        )
                }));

        let max_val = bars.iter().map(|b| b.total).fold(0.0_f64, f64::max);
        let body = if bars.is_empty() || max_val <= 0.0 {
            let empty_msg = if metric == LiveMetric::Cost {
                t.tr("No cost in this range.", "这段时间没有费用。")
            } else {
                t.tr("No usage in this range.", "这段时间没有用量。")
            };
            row()
                .h(px(158.0))
                .justify_center()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(empty_msg)
        } else {
            let bar_h_max = 136.0_f32;
            let avg_ratio = (avg / max_val).clamp(0.0, 1.0) as f32;
            let line_color = t.c("border-strong");
            let gap_px = if bars.len() > 36 {
                1.5
            } else if bars.len() > 16 {
                3.0
            } else {
                8.0
            };
            let label_stride = (bars.len() / 7).max(1);

            let mut bars_row = row()
                .relative()
                .items_end()
                .h(px(bar_h_max + 22.0))
                .pt(px(10.0))
                .gap(px(gap_px))
                .child(
                    gpui::canvas(
                        move |_, _, _| (),
                        move |bounds, _, window, _| {
                            if avg_ratio <= 0.0 {
                                return;
                            }
                            let ox = px_val(bounds.origin.x);
                            let oy = px_val(bounds.origin.y) + 10.0 + bar_h_max * (1.0 - avg_ratio);
                            let w = px_val(bounds.size.width);
                            let mut b =
                                PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(3.0)]);
                            b.move_to(point(px(ox), px(oy)));
                            b.line_to(point(px(ox + w), px(oy)));
                            if let Ok(path) = b.build() {
                                window.paint_path(path, line_color);
                            }
                        },
                    )
                    .size_full()
                    .absolute()
                    .top_0()
                    .left_0(),
                );

            let last_idx = bars.len().saturating_sub(1);
            for (i, bucket) in bars.iter().enumerate() {
                let mut stack = col()
                    .justify_end()
                    .w_full()
                    .max_w(px(34.0))
                    .h(px(bar_h_max))
                    .gap(px(1.0));

                let mut segs: Vec<(Hsla, f32)> = Vec::new();
                for agent_id in snapshot.summary.agents.iter().rev() {
                    let v = bucket.by_agent.get(agent_id).copied().unwrap_or(0.0);
                    if v > 0.0 {
                        let color = agent_series_color(agent_id, &snapshot.summary.agents, t);
                        segs.push((color, (v / max_val) as f32));
                    }
                }
                let seg_count = segs.len();
                for (si, (color, ratio)) in segs.into_iter().enumerate() {
                    let is_top = si == 0;
                    let is_bottom = si + 1 == seg_count;
                    let h = (bar_h_max * ratio).max(2.5);
                    stack = stack.child(
                        div()
                            .w_full()
                            .h(px(h))
                            .rounded_t(px(if is_top { 3.5 } else { 1.0 }))
                            .when(is_bottom, |el| el.rounded_b(px(2.5)))
                            .bg(color),
                    );
                }

                let show_label = i == 0
                    || i == last_idx
                    || (i % label_stride == 0 && last_idx - i >= label_stride / 2);
                bars_row = bars_row.child(
                    col()
                        .flex_1()
                        .min_w(px(2.0))
                        .items_center()
                        .gap(px(5.0))
                        .child(stack)
                        .child(
                            div()
                                .h(px(14.0))
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .text_color(t.c("text-tertiary"))
                                .child(if show_label {
                                    bucket.label.clone()
                                } else {
                                    String::new()
                                }),
                        ),
                );
            }
            bars_row
        };

        let avg_label: Option<SharedString> = (avg > 0.0).then(|| {
            let val = format_metric_value(avg, metric);
            let kind = match unit {
                TrendUnit::Hour => t.tr("Hourly avg", "时均"),
                TrendUnit::Day => t.tr("Daily avg", "日均"),
                TrendUnit::Week => t.tr("Weekly avg", "周均"),
                TrendUnit::Month => t.tr("Monthly avg", "月均"),
            };
            format!("{kind}: {val}").into()
        });

        surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("fill-ink"))
                                    .child(title),
                            )
                            .when_some(avg_label, |el, lbl| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .line_height(px(16.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(lbl),
                                )
                            }),
                    )
                    .child(legend),
            )
            .child(body)
    }

    fn render_live_breakdown_card(
        &self,
        snapshot: &UsageSnapshot,
        figures: &FiguresSummary,
        metric: LiveMetric,
        scope: LiveScope,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let dim = self.pages.usage.breakdown_dim;
        let live_dim = match dim {
            BreakdownDim::Model => LiveBreakdownDim::Model,
            BreakdownDim::Project => LiveBreakdownDim::Project,
            BreakdownDim::Agent => LiveBreakdownDim::Agent,
            BreakdownDim::TokenType => LiveBreakdownDim::TokenType,
        };
        let slices = compute_breakdown(
            snapshot,
            figures,
            live_dim,
            self.live_usage.agent_filter.as_deref(),
            metric,
            scope,
            t,
        );

        let tabs = seg_track(t)
            .flex_wrap()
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
                    cx.notify();
                })),
            )
            .child(
                seg_btn(
                    "live-usg-bd-ag",
                    t.tr("Agent", "智能体"),
                    None,
                    dim == BreakdownDim::Agent,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.breakdown_dim = BreakdownDim::Agent;
                    cx.notify();
                })),
            )
            .child(
                seg_btn(
                    "live-usg-bd-type",
                    t.tr("Type", "类型"),
                    None,
                    dim == BreakdownDim::TokenType,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.breakdown_dim = BreakdownDim::TokenType;
                    cx.notify();
                })),
            );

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
        } else if slices.is_empty() {
            row()
                .h(px(140.0))
                .justify_center()
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No usage in this range.", "这段时间没有用量。"))
        } else {
            let colored: Vec<(Hsla, &crate::usage_live::BreakdownSlice)> = slices
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let c = if dim == BreakdownDim::Agent && s.drillable {
                        agent_series_color(&s.key, &snapshot.summary.agents, t)
                    } else {
                        series_color(i, t)
                    };
                    (c, s)
                })
                .collect();

            let arc_data: Vec<(f32, Hsla)> =
                colored.iter().map(|(c, s)| (s.share as f32, *c)).collect();
            let donut = div().flex_none().w(px(88.0)).h(px(88.0)).child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, _, window, _| {
                        let center = point(
                            px(px_val(bounds.origin.x) + px_val(bounds.size.width) * 0.5),
                            px(px_val(bounds.origin.y) + px_val(bounds.size.height) * 0.5),
                        );
                        let radius = 34.0;
                        let mut cursor = -FRAC_PI_2;
                        let gap = if arc_data.len() > 1 { 0.06 } else { 0.002 };
                        for &(share, color) in &arc_data {
                            let sweep = (TAU * share - gap).max(0.03);
                            if let Some(path) =
                                stroke_arc_path(center, radius, cursor, sweep, 9.5, LineCap::Butt)
                            {
                                window.paint_path(path, color);
                            }
                            cursor += TAU * share;
                        }
                    },
                )
                .size_full(),
            );

            let mut table = col().flex_1().min_w_0().gap(px(4.0));
            for (i, (color, slice)) in colored.into_iter().enumerate() {
                let val_str = if !slice.priced {
                    t.tr("No price", "无价格").to_string()
                } else if dim == BreakdownDim::TokenType {
                    format_tokens_compact(slice.value)
                } else {
                    format_metric_value(slice.value, metric)
                };
                let key_owned = slice.key.clone();
                let drillable = slice.drillable;
                table = table.child(
                    row()
                        .id(("live-usg-bd-row", i))
                        .justify_between()
                        .px(px(7.0))
                        .py(px(4.5))
                        .rounded(px(6.0))
                        .when(drillable, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| match dim {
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
                                }))
                        })
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(7.0))
                                .child(status_dot(color, 7.5))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .line_height(px(16.0))
                                        .text_color(t.c("text-primary"))
                                        .child(slice.label.clone()),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.5))
                                        .line_height(px(16.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(val_str),
                                )
                                .child(
                                    div()
                                        .w(px(32.0))
                                        .text_right()
                                        .text_size(px(11.0))
                                        .line_height(px(16.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format!("{:.0}%", slice.share * 100.0)),
                                ),
                        ),
                );
            }
            row().items_center().gap(px(12.0)).child(donut).child(table)
        };

        surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("fill-ink"))
                            .child(t.tr("Breakdown", "明细")),
                    )
                    .child(tabs),
            )
            .child(body)
    }

    fn render_live_activity_card(
        &self,
        snapshot: &UsageSnapshot,
        days: &[DayAggregate],
        small: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let max_weeks = if small { 22_usize } else { 32_usize };
        let cell_px = if small { 9.5 } else { 11.0 };
        let heat = compute_heatmap(snapshot, days, max_weeks);
        let sel = self.live_usage.selected_day_ms;
        let base_cell = t.c("heat-0");
        let peak_cell = t.c("series-1");

        let mut selected_info: Option<SharedString> = None;
        let mut grid = row().gap(px(3.0)).overflow_hidden();

        for (w, column) in heat.columns.iter().enumerate() {
            let mut week_col = col().gap(px(3.0));
            for (d, cell_opt) in column.iter().enumerate() {
                if let Some(cell) = cell_opt {
                    let level_ratio = match cell.level {
                        0 => 0.0,
                        1 => 0.25,
                        2 => 0.48,
                        3 => 0.72,
                        _ => 0.94,
                    };
                    let fill = if level_ratio == 0.0 {
                        base_cell
                    } else if cell.in_range {
                        mix(base_cell, peak_cell, level_ratio)
                    } else {
                        mix(base_cell, t.c("text-tertiary"), level_ratio * 0.55)
                    };
                    let day_ms = cell.day_ms;
                    let is_sel = sel == Some(day_ms);
                    if is_sel {
                        let date_str = format_local_date(day_ms);
                        let tok_str = format_tokens_compact(cell.tokens);
                        let extra = match cell.cost {
                            Some(c) if c > 0.0 => format!(" · {}", format_cost(c)),
                            _ if cell.requests > 0 => {
                                format!(" · {} {}", cell.requests, t.tr("req", "次"))
                            }
                            _ => String::new(),
                        };
                        selected_info = Some(
                            format!("{date_str}: {tok_str} {}{extra}", t.tr("tokens", "token"))
                                .into(),
                        );
                    }
                    week_col = week_col.child(
                        div()
                            .id(("live-usg-heat", w * 7 + d))
                            .w(px(cell_px))
                            .h(px(cell_px))
                            .rounded(px(2.5))
                            .bg(fill)
                            .cursor_pointer()
                            .when(is_sel, |el| el.border_1().border_color(t.c("text-primary")))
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
                } else {
                    week_col = week_col.child(div().w(px(cell_px)).h(px(cell_px)));
                }
            }
            grid = grid.child(week_col);
        }

        let subtitle: SharedString = if let Some(info) = selected_info {
            info
        } else if heat.active_days > 0 {
            if t.zh {
                format!(
                    "活跃 {}/{} 天 · 当前连续 {} 天 · 最长 {} 天",
                    heat.active_days, heat.total_days, heat.current_streak, heat.longest_streak
                )
                .into()
            } else {
                format!(
                    "{}/{} active days · {}d streak · {}d longest",
                    heat.active_days, heat.total_days, heat.current_streak, heat.longest_streak
                )
                .into()
            }
        } else {
            t.tr("No daily activity recorded yet", "还没有记录到每日活跃数据")
                .into()
        };

        let legend = row()
            .gap(px(4.0))
            .text_size(px(11.0))
            .line_height(px(14.0))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("Less", "少"))
            .children([0.0_f32, 0.25, 0.48, 0.72, 0.94].into_iter().map(|lv| {
                div()
                    .w(px(9.5))
                    .h(px(9.5))
                    .rounded(px(2.0))
                    .bg(if lv == 0.0 {
                        base_cell
                    } else {
                        mix(base_cell, peak_cell, lv)
                    })
            }))
            .child(t.tr("More", "多"));

        surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("fill-ink"))
                                    .child(t.tr("Activity", "活动")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(subtitle),
                            ),
                    )
                    .child(legend),
            )
            .child(grid)
    }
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

fn render_live_plan_card(card: &PlanCard, view: LimitView, now: i64, t: Theme) -> Div {
    let primary = &card.limits[0];
    let secondary = card.limits.get(1);

    let effective_used = |lim: &crate::usage_live::PlanLimit| -> f32 {
        let stale = lim.resets_at.is_some_and(|r| r <= now);
        if stale {
            0.0
        } else {
            (lim.used_percent.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0) as f32
        }
    };

    let used_outer = effective_used(primary);
    let val_outer = if view == LimitView::Used {
        used_outer
    } else {
        (1.0 - used_outer).clamp(0.0, 1.0)
    };
    let used_inner = secondary.map(effective_used);
    let val_inner = used_inner.map(|u| {
        if view == LimitView::Used {
            u
        } else {
            (1.0 - u).clamp(0.0, 1.0)
        }
    });

    let ring_color = |used: f32, state: &str| {
        if state == "reached" || used >= 0.9 {
            t.c("limit-bad")
        } else if state == "warning" || used >= 0.7 {
            t.c("limit-warn")
        } else {
            t.c("limit-ok")
        }
    };
    let c_outer = ring_color(used_outer, &primary.state);
    let c_inner = secondary
        .zip(used_inner)
        .map(|(lim, u)| ring_color(u, &lim.state));
    let track_c = t.c("track");

    let ring = div()
        .relative()
        .flex_none()
        .w(px(58.0))
        .h(px(58.0))
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, _, window, _| {
                    let center = point(
                        px(px_val(bounds.origin.x) + px_val(bounds.size.width) * 0.5),
                        px(px_val(bounds.origin.y) + px_val(bounds.size.height) * 0.5),
                    );
                    if let Some(bg_o) =
                        stroke_arc_path(center, 24.0, -FRAC_PI_2, TAU - 0.01, 4.5, LineCap::Round)
                    {
                        window.paint_path(bg_o, track_c);
                    }
                    if let Some(fg_o) = stroke_arc_path(
                        center,
                        24.0,
                        -FRAC_PI_2,
                        TAU * val_outer,
                        4.5,
                        LineCap::Round,
                    ) {
                        window.paint_path(fg_o, c_outer);
                    }
                    if let (Some(vi), Some(ci)) = (val_inner, c_inner) {
                        if let Some(bg_i) = stroke_arc_path(
                            center,
                            16.5,
                            -FRAC_PI_2,
                            TAU - 0.01,
                            4.0,
                            LineCap::Round,
                        ) {
                            window.paint_path(bg_i, track_c);
                        }
                        if let Some(fg_i) =
                            stroke_arc_path(center, 16.5, -FRAC_PI_2, TAU * vi, 4.0, LineCap::Round)
                        {
                            window.paint_path(fg_i, ci);
                        }
                    }
                },
            )
            .size_full(),
        )
        .child(
            row()
                .absolute()
                .inset_0()
                .justify_center()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(format!("{:.0}%", val_outer * 100.0)),
        );

    let mark = live_agent_mark(&card.harness_id);
    let summary_line = match (secondary, val_inner) {
        (Some(sec), Some(vi)) => format!(
            "{}: {:.0}% · {}: {:.0}%",
            primary.label,
            val_outer * 100.0,
            sec.label,
            vi * 100.0
        ),
        _ => format!("{}: {:.0}%", primary.label, val_outer * 100.0),
    };

    let mut reset_parts = Vec::new();
    if let Some(r) = primary.resets_at {
        reset_parts.push(format!(
            "{} {}",
            primary.label,
            format_reset_relative(r, now, t)
        ));
    }
    if let Some(sec) = secondary
        && let Some(r) = sec.resets_at
    {
        reset_parts.push(format!(
            "{} {}",
            sec.label,
            format_reset_relative(r, now, t)
        ));
    }
    let reset_line = if reset_parts.is_empty() {
        t.tr("Active plan window", "当前套餐窗口").to_string()
    } else {
        reset_parts.join(" · ")
    };

    let mut title_row = row()
        .gap(px(6.0))
        .child(icon(mark, 14.5, agent_mark_color(mark, t)))
        .child(
            div()
                .truncate()
                .text_size(px(12.5))
                .line_height(px(18.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(card.name.clone()),
        );

    if let Some(tier) = &card.tier {
        title_row = title_row.child(
            div()
                .px(px(5.5))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(t.c("bg-subtle"))
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(t.c("text-tertiary"))
                .child(tier.clone()),
        );
    }

    row()
        .flex_1()
        .px(px(13.0))
        .py(px(11.0))
        .gap(px(12.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"))
        .child(ring)
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(3.0))
                .child(title_row)
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(t.c("text-secondary"))
                        .child(summary_line),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .text_color(t.c("text-tertiary"))
                        .child(reset_line),
                ),
        )
}

fn render_live_figures(
    snapshot: &UsageSnapshot,
    figures: &FiguresSummary,
    before: Option<&FiguresSummary>,
    trend_bars: &[TrendBucket],
    scope: LiveScope,
    narrow: bool,
    t: Theme,
) -> Div {
    let used = figures.active_days > 0;
    let p = &figures.parts;
    let total_tok = figures.total_tokens;

    // 1. Token composition bar
    let comp_bar = if total_tok > 0.0 {
        let cr = (p.cache_read / total_tok).clamp(0.0, 1.0) as f32;
        let inp = (p.input / total_tok).clamp(0.0, 1.0) as f32;
        let cw = (p.cache_write / total_tok).clamp(0.0, 1.0) as f32;
        let out = ((p.output + p.reasoning) / total_tok).clamp(0.0, 1.0) as f32;
        row()
            .w_full()
            .h(px(6.0))
            .gap(px(2.0))
            .rounded(px(3.0))
            .overflow_hidden()
            .when(cr > 0.0, |el| {
                el.child(div().w(gpui::relative(cr)).h_full().bg(t.c("series-1")))
            })
            .when(inp > 0.0, |el| {
                el.child(div().w(gpui::relative(inp)).h_full().bg(t.c("series-2")))
            })
            .when(cw > 0.0, |el| {
                el.child(div().w(gpui::relative(cw)).h_full().bg(t.c("series-3")))
            })
            .when(out > 0.0, |el| {
                el.child(div().w(gpui::relative(out)).h_full().bg(t.c("series-4")))
            })
    } else {
        row()
            .w_full()
            .h(px(6.0))
            .rounded(px(3.0))
            .bg(t.c("bg-subtle"))
    };

    let tok_val = if used {
        format_tokens_compact(total_tok)
    } else {
        "—".into()
    };
    let tok_hint = format_versus_hint(
        snapshot,
        total_tok,
        before.map(|b| b.total_tokens),
        if used {
            format!(
                "{:.0}% {} · {:.0}% {}",
                (p.cache_read / total_tok) * 100.0,
                t.tr("cache", "缓存"),
                (p.input / total_tok) * 100.0,
                t.tr("in", "输入")
            )
        } else {
            t.tr("No usage", "无用量").into()
        },
        t,
    );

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
    let req_hint = format_versus_hint(
        snapshot,
        req_count as f64,
        prev_req,
        if used && figures.active_days > 0 {
            let avg_d = req_count as f64 / figures.active_days as f64;
            if t.zh {
                format!(
                    "活跃 {}/{} 天 · 日均 {:.1}",
                    figures.active_days, figures.days_in_range, avg_d
                )
            } else {
                format!(
                    "{}/{} active days · {:.1}/day",
                    figures.active_days, figures.days_in_range, avg_d
                )
            }
        } else {
            t.tr("No usage", "无用量").into()
        },
        t,
    );
    let req_bars = render_mini_bars(trend_bars, t.c("series-2"), t);

    // 3. Estimated API cost card
    let cost_val = match p.cost {
        Some(c) if used => format_cost(c),
        _ => "—".into(),
    };
    let cost_fallback = if !used {
        t.tr("No usage", "无用量").to_string()
    } else if !figures.priced {
        t.tr("No model used had a price", "用到的模型都没有价格")
            .to_string()
    } else if p.unpriced_tokens > 0.0 {
        format!(
            "{} {}",
            format_tokens_compact(p.unpriced_tokens),
            t.tr("not priced", "没有价格")
        )
    } else {
        t.tr("Estimated at API prices", "按 API 价格估算")
            .to_string()
    };
    let cost_hint = match p.cost {
        Some(c) if used => format_versus_hint(
            snapshot,
            c,
            before.map(|b| b.parts.cost.unwrap_or(0.0)),
            cost_fallback,
            t,
        ),
        _ => cost_fallback,
    };
    let cost_bars = render_mini_bars(trend_bars, t.c("series-1"), t);

    // 4. From cache card
    let cache_share = figures.cache_share;
    let cache_val = match cache_share {
        Some(s) => format!("{:.1}%", s * 100.0),
        None => "—".into(),
    };
    let cache_bar = row()
        .w_full()
        .h(px(6.0))
        .rounded(px(3.0))
        .bg(t.c("bg-subtle"))
        .overflow_hidden()
        .when_some(cache_share.filter(|s| *s > 0.0), |el, s| {
            el.child(
                div()
                    .w(gpui::relative(s.clamp(0.0, 1.0) as f32))
                    .h_full()
                    .bg(t.c("series-3")),
            )
        });
    let cache_hint = if !used || p.cache_read <= 0.0 {
        t.tr("Nothing was read from the cache", "没有从缓存读取")
            .to_string()
    } else if p.cache_saved > 0.0 {
        if t.zh {
            format!("按 API 价格节省 {}", format_cost(p.cache_saved))
        } else {
            format!("{} saved at API prices", format_cost(p.cache_saved))
        }
    } else if t.zh {
        format!(
            "读取 {} · 写入 {}",
            format_tokens_compact(p.cache_read),
            format_tokens_compact(p.cache_write)
        )
    } else {
        format!(
            "{} read · {} written",
            format_tokens_compact(p.cache_read),
            format_tokens_compact(p.cache_write)
        )
    };

    div()
        .grid()
        .grid_cols(if narrow { 2 } else { 4 })
        .gap(px(12.0))
        .child(live_figure_card(
            "DatabaseIcon",
            t.tr("Total tokens", "总 Token 数"),
            tok_val,
            tok_hint,
            comp_bar,
            t,
        ))
        .child(live_figure_card(
            "ArrowUpRight01Icon",
            if is_turns {
                t.tr("Turns", "轮数")
            } else {
                t.tr("Requests", "请求数")
            },
            req_val,
            req_hint,
            req_bars,
            t,
        ))
        .child(live_figure_card(
            "Coins01Icon",
            t.tr("Estimated API cost", "估算 API 费用"),
            cost_val,
            cost_hint,
            cost_bars,
            t,
        ))
        .child(live_figure_card(
            "Activity01Icon",
            t.tr("From cache", "来自缓存"),
            cache_val,
            cache_hint,
            cache_bar,
            t,
        ))
}

fn format_versus_hint(
    snapshot: &UsageSnapshot,
    current: f64,
    previous: Option<f64>,
    fallback: String,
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
    if let Some(prev) = previous
        && let Some(delta) = format_delta_pct(current, prev)
    {
        return if snapshot.compare_kind == "sameTime" {
            if t.zh {
                format!("比昨天同期 {delta}")
            } else {
                format!("{delta} vs yesterday")
            }
        } else if t.zh {
            format!("较上一周期 {delta}")
        } else {
            format!("{delta} vs prior period")
        };
    }
    fallback
}

fn render_mini_bars(bars: &[TrendBucket], color: Hsla, t: Theme) -> Div {
    let take = bars.len().min(12);
    let slice = &bars[bars.len().saturating_sub(take)..];
    let max_v = slice.iter().map(|b| b.total).fold(0.0_f64, f64::max);
    if slice.is_empty() || max_v <= 0.0 {
        return row()
            .items_end()
            .h(px(16.0))
            .gap(px(3.0))
            .children((0..7).map(|_| {
                div()
                    .flex_1()
                    .h(px(3.0))
                    .rounded(px(2.0))
                    .bg(t.c("bg-subtle"))
            }));
    }
    row()
        .items_end()
        .h(px(16.0))
        .gap(px(3.0))
        .children(slice.iter().map(|b| {
            let ratio = (b.total / max_v).clamp(0.0, 1.0) as f32;
            div()
                .flex_1()
                .h(px((16.0 * ratio).max(2.5)))
                .rounded(px(2.0))
                .bg(if b.total > 0.0 {
                    color.opacity(0.45 + 0.55 * ratio)
                } else {
                    t.c("bg-subtle")
                })
        }))
}

fn render_live_time_of_day_card(
    snapshot: &UsageSnapshot,
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
    t: Theme,
) -> Div {
    let tod = compute_time_of_day(&snapshot.summary, agent_filter, metric, scope);
    let peak_label: SharedString = match tod.peak_window {
        Some((start, end)) => {
            if t.zh {
                format!("高峰 {start:02}:00–{end:02}:00").into()
            } else {
                format!("Peak {start:02}:00–{end:02}:00").into()
            }
        }
        None => t.tr("No usage", "无用量").into(),
    };

    let bars = row()
        .items_end()
        .h(px(82.0))
        .gap(px(3.0))
        .children(tod.hours.into_iter().map(|v| {
            let ratio = if tod.max_val > 0.0 {
                (v / tod.max_val).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            div()
                .flex_1()
                .h(px(if v > 0.0 {
                    (74.0 * ratio).max(3.0)
                } else {
                    2.5
                }))
                .rounded_t(px(2.5))
                .bg(if v <= 0.0 {
                    t.c("bg-subtle")
                } else if ratio > 0.75 {
                    t.c("series-1")
                } else {
                    t.c("series-1").opacity(0.45)
                })
        }));

    surface_card(t)
        .p(px(16.0))
        .gap(px(10.0))
        .child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("fill-ink"))
                        .child(t.tr("Time of day", "按小时的分布")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.0))
                        .text_color(t.c("text-tertiary"))
                        .child(peak_label),
                ),
        )
        .child(bars)
        .child(
            row()
                .justify_between()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(t.c("text-tertiary"))
                .child("00:00")
                .child("06:00")
                .child("12:00")
                .child("18:00")
                .child("23:00"),
        )
}

fn render_live_footnote(snapshot: &UsageSnapshot, figures: &FiguresSummary, t: Theme) -> Div {
    let mut parts: Vec<String> = Vec::new();
    if !snapshot.summary.prices_as_of.is_empty() {
        if t.zh {
            parts.push(format!(
                "费用按 {} 的 API 价格估算",
                snapshot.summary.prices_as_of
            ));
        } else {
            parts.push(format!(
                "Costs are estimates at API prices as of {}",
                snapshot.summary.prices_as_of
            ));
        }
    }
    if figures.parts.unpriced_tokens > 0.0 {
        let tok = format_tokens_compact(figures.parts.unpriced_tokens);
        if t.zh {
            parts.push(format!("{tok} token 没有价格，未计入"));
        } else {
            parts.push(format!("{tok} tokens without a price aren’t counted"));
        }
    }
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
        let joined = log_agents.join(", ");
        if t.zh {
            parts.push(format!("{joined} 按自己的日志统计"));
        } else {
            parts.push(format!("{joined} from their own logs"));
        }
    }
    if !kettu_agents.is_empty() {
        let joined = kettu_agents.join(", ");
        if t.zh {
            parts.push(format!("{joined} 按 Kettu 的记录统计"));
        } else {
            parts.push(format!("{joined} from Kettu’s record"));
        }
    }
    if let Some(synced) = snapshot.status.latest_synced_at {
        let d = format_local_date(synced);
        if t.zh {
            parts.push(format!("日志同步于 {d}"));
        } else {
            parts.push(format!("Logs synced {d}"));
        }
    }
    let text = if parts.is_empty() {
        format!(
            "{} · {}",
            t.tr("Local host usage", "本机真实用量"),
            format_local_date(snapshot.generated_at)
        )
    } else {
        parts.join(" · ")
    };

    row()
        .gap(px(6.0))
        .text_size(px(11.5))
        .line_height(px(16.0))
        .text_color(t.c("text-tertiary"))
        .child(icon("InformationCircleIcon", 13.0, t.c("text-tertiary")))
        .child(div().whitespace_normal().child(text))
}

fn render_live_first_run(from_computer: bool, t: Theme) -> Div {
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
                .max_w(px(if t.zh { 27.0 * 13.0 } else { 430.0 }))
                .whitespace_normal()
                .text_color(t.c("shell-muted"))
                .child(if from_computer {
                    t.tr(
                        "Kettu counts the tokens of every turn it runs from now on.",
                        "从现在起，Kettu 会记下它运行的每一轮对话的 token。",
                    )
                } else {
                    t.tr(
                        "Kettu counts the tokens of every turn it runs from now on. Start a local agent turn and refresh to see real usage here.",
                        "从现在起，Kettu 会记下它运行的每一轮对话的 token。运行一轮本机智能体对话后刷新即可在此查看真实用量。",
                    )
                }),
        )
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

    surface_card(t)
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
        surface_card(t)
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

fn live_figure_card(
    icon_name: &'static str,
    label: &'static str,
    value: String,
    hint: String,
    chart: Div,
    t: Theme,
) -> Div {
    surface_card(t)
        .min_w_0()
        .p(px(14.0))
        .gap(px(7.0))
        .child(
            row()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(t.c("text-secondary"))
                        .child(label),
                )
                .child(icon(icon_name, 13.5, t.c("text-tertiary"))),
        )
        .child(
            div()
                .font_family("Manrope")
                .text_size(px(21.0))
                .line_height(px(26.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(value),
        )
        .child(chart)
        .child(
            div()
                .truncate()
                .text_size(px(11.5))
                .line_height(px(16.0))
                .text_color(t.c("text-tertiary"))
                .child(hint),
        )
}

fn drill_tag(id: &'static str, kind: &'static str, value: String, t: Theme) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .h(px(22.0))
        .px(px(7.0))
        .gap(px(4.5))
        .rounded(px(6.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-surface"))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(t.c("text-tertiary"))
                .child(kind),
        )
        .child(
            div()
                .max_w(px(180.0))
                .truncate()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(value),
        )
        .child(icon("Cancel01Icon", 11.0, t.c("text-tertiary")))
}

fn format_metric_value(value: f64, metric: LiveMetric) -> String {
    match metric {
        LiveMetric::Tokens => format_tokens_compact(value),
        LiveMetric::Requests => format_count_compact(value.round().max(0.0) as u64),
        LiveMetric::Cost => format_cost(value),
    }
}
