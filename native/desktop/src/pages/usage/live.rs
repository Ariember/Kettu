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
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
    usage_live::{
        DayAggregate, FiguresSummary, LiveBreakdownDim, LiveMetric, LiveRange, LiveScope, PlanCard,
        ScanProgress, TrendBucket, TrendUnit, UsagePicker, UsageSnapshot, aggregate_days,
        compute_breakdown, compute_figures, compute_heatmap, compute_time_of_day, compute_trend,
        display_agent_name, format_bytes_compact, format_cost, format_count_compact,
        format_delta_pct, format_local_date, format_reset_relative, format_tokens_compact,
        live_agent_mark, local_date_parts, usage_error_label,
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
            let content = col()
                .w_full()
                .max_w(px(1200.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bare_header(false, cx))
                .child(self.render_live_plan_limits(&[], inner, cx))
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
                .child(self.render_live_plan_limits(&snapshot.limits, inner, cx))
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
        let plan_limits = self.render_live_plan_limits(&snapshot.limits, inner, cx);
        let figures_grid = render_live_figures(
            snapshot,
            &figures,
            before_figures.as_ref(),
            &days,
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
                .child(div().w(px(side_w)).flex_none().child(breakdown_card))
        };

        let activity_w = if narrow { inner } else { inner - side_w - 12.0 };
        let activity_card = self.render_live_activity_card(snapshot, &days, activity_w, cx);
        let tod_card = render_live_time_of_day_card(snapshot, agent_flt, metric, scope, t);
        let activity_row = if narrow {
            col().gap(px(12.0)).child(activity_card).child(tod_card)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(activity_card))
                .child(div().w(px(side_w)).flex_none().child(tod_card))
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

        let menu = self.render_usage_picker(snapshot, cx);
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

    /// The agent or source menu under its header button.
    fn render_usage_picker(
        &self,
        snapshot: &UsageSnapshot,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let (kind, at) = self.live_usage.picker?;
        // (label, selected, value): `None` value means all agents.
        let items: Vec<(SharedString, bool, Option<String>)> = match kind {
            UsagePicker::Agent => {
                let current = self.live_usage.agent_filter.as_deref();
                std::iter::once((
                    t.tr("All agents", "全部智能体").into(),
                    current.is_none(),
                    None,
                ))
                .chain(snapshot.summary.agents.iter().map(|a| {
                    (
                        display_agent_name(a, &snapshot.agent_names).into(),
                        current == Some(a.as_str()),
                        Some(a.clone()),
                    )
                }))
                .collect()
            }
            UsagePicker::Source => {
                let scope = self.live_usage.scope;
                vec![
                    (
                        t.tr("Logs + Kettu", "日志 + Kettu").into(),
                        scope == LiveScope::Computer,
                        Some("computer".into()),
                    ),
                    (
                        t.tr("Kettu only", "仅 Kettu").into(),
                        scope == LiveScope::Kettu,
                        Some("kettu".into()),
                    ),
                ]
            }
        };
        let mut panel = col()
            .id("live-usg-picker")
            .occlude()
            .min_w(px(180.0))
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
        for (i, (label, selected, value)) in items.into_iter().enumerate() {
            panel = panel.child(
                row()
                    .id(("live-usg-picker-item", i))
                    .role(gpui::Role::MenuItem)
                    .h(px(30.0))
                    .px(px(8.0))
                    .gap(px(8.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(12.5))
                    .text_color(t.c("text-primary"))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(selected, |el| {
                        el.child(icon("Tick02Icon", 14.0, t.c("control-on")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_usage.picker = None;
                        match kind {
                            UsagePicker::Agent => {
                                this.live_usage.agent_filter = value.clone();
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
                                    this.request_live_usage(false, cx);
                                } else {
                                    cx.notify();
                                }
                            }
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

        let agent_label: SharedString = match agent_flt {
            Some(a) => display_agent_name(a, &snapshot.agent_names).into(),
            None => t.tr("All agents", "全部智能体").into(),
        };
        let mut top_right = row().flex_wrap().gap(px(8.0)).child(
            picker_btn("live-usg-pick-agent", "CpuIcon", agent_label, t).on_click(cx.listener(
                |this, _, window, cx| this.toggle_usage_picker(UsagePicker::Agent, window, cx),
            )),
        );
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

        let sync_tip: SharedString = if syncing {
            t.tr("Syncing…", "同步中…").into()
        } else if from_computer {
            t.tr("Sync now", "立即同步").into()
        } else {
            t.tr("Refresh", "刷新").into()
        };
        top_right = top_right
            .child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(4.0))
                    .bg(t.c("border-strong")),
            )
            .child(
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
                        if syncing {
                            t.c("text-primary")
                        } else {
                            t.c("text-secondary")
                        },
                    ))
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
                    .when(loading, |el| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Updating…", "更新中…")),
                        )
                    }),
            )
            .child(top_right);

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
            .gap_x(px(12.0))
            .gap_y(px(8.0))
            .pb(px(10.0))
            .child(metric_seg)
            .child(range_seg);

        let mut wrap = col().child(top_bar).child(toolbar);

        if agent_flt.is_some() || model_flt.is_some() || proj_flt.is_some() {
            let mut tags = row().flex_wrap().gap(px(6.0)).pb(px(10.0));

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

    fn render_live_plan_limits(
        &self,
        cards: &[PlanCard],
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let narrow = width <= 600.0;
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

        let n = valid_cards.len();
        let cols = if narrow {
            1
        } else if n <= 2 || width <= 1080.0 {
            2
        } else {
            n.min(4) as u16
        };
        let grid = div().grid().grid_cols(cols).gap(px(12.0)).children(
            valid_cards
                .into_iter()
                .map(|card| render_live_plan_card(card, view, now, t)),
        );

        col()
            .w_full()
            .child(head.h(px(24.0)).mt(px(2.0)).mb(px(8.0)))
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

        let legend = row().flex_wrap().gap_x(px(10.0)).gap_y(px(2.0)).children(
            active_agents.iter().enumerate().map(|(leg_i, agent_id)| {
                let id_owned = agent_id.clone();
                let color = agent_series_color(agent_id, &snapshot.summary.agents, t);
                let lbl = display_agent_name(agent_id, &snapshot.agent_names);
                let total: f64 = bars
                    .iter()
                    .map(|b| b.by_agent.get(agent_id).copied().unwrap_or(0.0))
                    .sum();
                let dimmed = agent_flt.is_some_and(|f| f != agent_id.as_str());
                row()
                    .id(("live-usg-trd-leg", leg_i))
                    .h(px(22.0))
                    .px(px(4.0))
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .opacity(if dimmed { 0.45 } else { 1.0 })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_usage.agent_filter =
                            if this.live_usage.agent_filter.as_deref() == Some(id_owned.as_str()) {
                                None
                            } else {
                                Some(id_owned.clone())
                            };
                        cx.notify();
                    }))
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
                            .child(format_metric_value(total, metric)),
                    )
            }),
        );

        let max_val = bars.iter().map(|b| b.total).fold(0.0_f64, f64::max);
        let body = if bars.is_empty() || max_val <= 0.0 {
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
            render_trend_plot(snapshot, bars, max_val, avg, metric, unit, t)
        };

        let avg_label: Option<SharedString> = (avg > 0.0).then(|| {
            let val = format_metric_value(avg, metric);
            let kind = match unit {
                TrendUnit::Hour => t.tr("Hourly avg", "时均"),
                TrendUnit::Day => t.tr("Daily avg", "日均"),
                TrendUnit::Week => t.tr("Weekly avg", "周均"),
                TrendUnit::Month => t.tr("Monthly avg", "月均"),
            };
            format!("{kind} {val}").into()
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
                    .child(legend.when_some(avg_label, |el, lbl| {
                        el.child(
                            row()
                                .h(px(22.0))
                                .gap(px(6.0))
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(dash_key(t))
                                .child(lbl),
                        )
                    })),
            )
            .child(body)
            .when_some(trend_footer(bars, metric, unit, t), |el, f| el.child(f))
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
                        // 1.5px between segments, as an angle on this radius.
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

            let sum: f64 = colored.iter().map(|(_, s)| s.value).sum();
            let count = colored.len();
            let mut table = col().mx(px(-6.0)).child(
                row()
                    .h(px(22.0))
                    .px(px(6.0))
                    .gap(px(8.0))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(div().flex_1().child(match dim {
                        BreakdownDim::Model => t.tr("Model", "模型"),
                        BreakdownDim::Project => t.tr("Project", "项目"),
                        BreakdownDim::Agent => t.tr("Agent", "智能体"),
                        BreakdownDim::TokenType => t.tr("Type", "类型"),
                    }))
                    .child(div().w(px(64.0)).text_right().child(match metric {
                        _ if dim == BreakdownDim::TokenType => t.tr("Tokens", "Token"),
                        LiveMetric::Tokens => t.tr("Tokens", "Token"),
                        LiveMetric::Requests => t.tr("Requests", "请求数"),
                        LiveMetric::Cost => t.tr("Cost", "费用"),
                    }))
                    .child(div().w(px(40.0)).text_right().child(t.tr("Share", "占比"))),
            );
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
                        .h(px(26.0))
                        .px(px(6.0))
                        .gap(px(8.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .rounded(px(5.0))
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
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(div().flex_none().size(px(8.0)).rounded(px(2.5)).bg(color))
                                .child(
                                    div()
                                        .truncate()
                                        .when(dim == BreakdownDim::Model, |el| {
                                            el.font_family("JetBrains Mono").text_size(px(12.0))
                                        })
                                        .when(dim != BreakdownDim::Model, |el| {
                                            el.text_size(px(12.5))
                                        })
                                        .text_color(t.c("fill-ink"))
                                        .child(slice.label.clone()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(64.0))
                                .text_right()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("fill-ink"))
                                .child(val_str),
                        )
                        .child(
                            div()
                                .w(px(40.0))
                                .text_right()
                                .text_size(px(12.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("{:.0}%", slice.share * 100.0)),
                        ),
                );
            }
            let sum_text = if dim == BreakdownDim::TokenType {
                format_tokens_compact(sum)
            } else {
                format_metric_value(sum, metric)
            };
            let in_n = match (dim, t.zh) {
                (BreakdownDim::Model, false) => format!("in {count} models"),
                (BreakdownDim::Project, false) => format!("in {count} projects"),
                (BreakdownDim::Agent, false) => format!("in {count} agents"),
                (BreakdownDim::TokenType, false) => format!("in {count} types"),
                (BreakdownDim::Model, true) => format!("共 {count} 个模型"),
                (BreakdownDim::Project, true) => format!("共 {count} 个项目"),
                (BreakdownDim::Agent, true) => format!("共 {count} 个智能体"),
                (BreakdownDim::TokenType, true) => format!("共 {count} 类"),
            };
            col()
                .child(
                    row().gap(px(18.0)).pb(px(10.0)).child(donut).child(
                        col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(22.0))
                                    .line_height(px(28.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(sum_text),
                            )
                            .child(card_meta(in_n, t)),
                    ),
                )
                .child(table)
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

    fn render_live_activity_card(
        &self,
        snapshot: &UsageSnapshot,
        days: &[DayAggregate],
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        const WEEKS: usize = 53;
        const GAP: f32 = 3.0;
        let heat = compute_heatmap(snapshot, days, WEEKS);
        let cells_w = (width - 28.0 - 26.0 - 4.0).max(0.0);
        let cell = ((cells_w - GAP * (WEEKS as f32 - 1.0)) / WEEKS as f32).max(3.0);
        let sel = self.live_usage.selected_day_ms;
        let palette = heat_palette(t);

        let mut selected_info: Option<SharedString> = None;
        let mut month_row = div().relative().h(px(16.0)).ml(px(26.0));
        let mut last_month_col: Option<usize> = None;
        let mut grid = row().gap(px(GAP)).items_start();
        let mut weekday_totals = [0.0_f64; 7];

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
                weekday_totals[c.weekday] += c.tokens;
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
                        _ if c.requests > 0 => format!(" · {} {}", c.requests, t.tr("req", "次")),
                        _ => String::new(),
                    };
                    selected_info = Some(
                        format!(
                            "{}: {} {}{extra}",
                            format_local_date(day_ms),
                            format_tokens_compact(c.tokens),
                            t.tr("tokens", "token")
                        )
                        .into(),
                    );
                }
                let tip: SharedString = format!(
                    "{} · {}",
                    format_local_date(day_ms),
                    format_tokens_compact(c.tokens)
                )
                .into();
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

        let meta: SharedString = selected_info.unwrap_or_else(|| {
            t.tr(
                "Last 12 months · days outside the range are gray",
                "最近 12 个月 · 范围外的日期显示为灰色",
            )
            .into()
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

        let total: f64 = weekday_totals.iter().sum();
        let busiest = weekday_totals
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .filter(|(_, v)| **v > 0.0)
            .map(|(i, v)| (i, v / total));
        let daily_avg = if heat.active_days > 0 {
            format_tokens_compact(total / heat.active_days as f64)
        } else {
            "—".into()
        };
        let days_unit = |n: usize| match (t.zh, n) {
            (true, _) => "天",
            (false, 1) => "day",
            _ => "days",
        };
        let stats: [(&str, String, String); 5] = [
            (
                t.tr("Active days", "活跃天数"),
                heat.active_days.to_string(),
                format!("{} {}", t.tr("of", "/"), heat.total_days),
            ),
            (t.tr("Daily average", "日均"), daily_avg, String::new()),
            (
                t.tr("Current streak", "当前连续"),
                heat.current_streak.to_string(),
                days_unit(heat.current_streak).to_string(),
            ),
            (
                t.tr("Longest streak", "最长连续"),
                heat.longest_streak.to_string(),
                days_unit(heat.longest_streak).to_string(),
            ),
            (
                t.tr("Busiest weekday", "最忙的一天"),
                busiest.map_or("—".into(), |(i, _)| weekday_name(i, t).to_string()),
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
fn plan_windows(card: &PlanCard, view: LimitView, now: i64) -> Vec<(f32, u8)> {
    card.limits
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

/// Concentric rings, first window innermost.
fn plan_ring(windows: &[(f32, u8)], size: f32, t: Theme) -> Div {
    // The first stroke/gap that keeps the hole open.
    let n = windows.len().max(1) as f32;
    let (stroke, gap) = [(6.0, 2.5), (5.0, 1.5), (4.0, 1.5), (3.0, 1.0)]
        .into_iter()
        .find(|(st, g)| size / 2.0 - n * (st + g) >= *st)
        .unwrap_or((2.0, 1.0));
    let track_alpha = if t.dark { 0.24 } else { 0.16 };
    let rings: Vec<(f32, f32, Hsla)> = windows
        .iter()
        .enumerate()
        .map(|(i, (v, l))| {
            let outer_index = windows.len() - 1 - i;
            let r = size / 2.0 - stroke / 2.0 - outer_index as f32 * (stroke + gap);
            (r, *v, level_color(*l, t))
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
                for &(r, v, color) in &rings {
                    if let Some(path) =
                        stroke_arc_path(center, r, -FRAC_PI_2, TAU - 0.001, stroke, LineCap::Butt)
                    {
                        window.paint_path(path, color.opacity(track_alpha));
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

fn render_live_plan_card(card: &PlanCard, view: LimitView, now: i64, t: Theme) -> Div {
    let windows = plan_windows(card, view, now);
    let ring = plan_ring(&windows, 80.0, t);

    let lines = col()
        .flex_1()
        .min_w_0()
        .gap(px(if windows.len() <= 2 { 8.0 } else { 3.0 }))
        .children(card.limits.iter().zip(&windows).map(|(lim, (v, l))| {
            row()
                .text_size(px(12.5))
                .line_height(px(19.0))
                .text_color(t.c("text-secondary"))
                .child(div().flex_1().min_w_0().truncate().child(lim.label.clone()))
                .child(
                    div()
                        .ml(px(8.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(percent_color(*l, t))
                        .child(format!("{:.0}%", v * 100.0)),
                )
        }));

    let next_reset = card
        .limits
        .iter()
        .filter_map(|lim| lim.resets_at.filter(|r| *r > now).map(|r| (r, lim)))
        .min_by_key(|(r, _)| *r);
    let end_line = row()
        .h(px(30.0))
        .pt(px(8.0))
        .gap(px(6.0))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(12.5))
        .text_color(t.c("text-tertiary"))
        .child(icon("Clock01Icon", 13.0, t.c("text-tertiary")))
        .child(match next_reset {
            Some((r, lim)) => row()
                .gap(px(4.0))
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(format_reset_relative(r, now, t)),
                )
                .child(div().truncate().child(format!("· {}", lim.label))),
            None => row().child(t.tr("Active plan window", "当前套餐窗口")),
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
                .h(px(22.0))
                .gap(px(8.0))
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
                }),
        )
        .child(row().gap(px(14.0)).child(ring).child(lines))
        .child(end_line)
}

impl Workbench {
    /// Width of the sidebar's plan limits popover.
    pub(crate) const PLAN_POPOVER_W: f32 = 320.0;

    /// The sidebar plan button's popover: every account's limits, the Used / Left switch and
    /// a row that opens the Usage page.
    pub(crate) fn render_plan_popover(
        &self,
        host: SharedString,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let view = if self.settings.usage_show_left {
            LimitView::Left
        } else {
            LimitView::Used
        };
        let now = now_ms();
        let cards: Vec<&PlanCard> = self
            .live_usage
            .snapshot
            .as_ref()
            .map(|s| s.limits.iter().filter(|c| !c.limits.is_empty()).collect())
            .unwrap_or_default();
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
                .child(if self.live_usage.is_loading() {
                    t.tr("Reading plan limits…", "正在读取套餐限额…")
                } else {
                    t.tr(
                        "No agent has reported plan limits yet.",
                        "还没有智能体报告套餐限额。",
                    )
                })
        } else {
            row().flex_wrap().items_start().gap(px(4.0)).children(
                cards.into_iter().enumerate().map(|(i, card)| {
                    let full = wide[i];
                    render_popover_plan_card(card, view, now, t)
                        .id(("plan-pop-card", i))
                        .w(px(if full { inner } else { half }))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.sidebar.close_popups();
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

fn render_popover_plan_card(card: &PlanCard, view: LimitView, now: i64, t: Theme) -> Div {
    let windows = plan_windows(card, view, now);
    let mark = live_agent_mark(&card.harness_id);
    col()
        .min_w_0()
        .p(px(8.0))
        .gap(px(8.0))
        .rounded(px(9.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .cursor_pointer()
        .hover(|s| s.border_color(t.c("focus-ring-color")))
        .child(
            row()
                .gap(px(6.0))
                .child(icon(mark, 15.0, agent_mark_color(mark, t)))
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
                            .ml_auto()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(tier),
                    )
                }),
        )
        .child(match plan_pools(card) {
            Some(pools) => row().children(pools.into_iter().enumerate().map(|(i, (name, idx))| {
                // Longest window first, as the web popover lists a pool.
                let shown: Vec<usize> = idx.into_iter().rev().collect();
                let rings: Vec<(f32, u8)> = shown.iter().map(|&k| windows[k]).collect();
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
                    .child(row().gap(px(7.0)).child(plan_ring(&rings, 32.0, t)).child(
                        col().flex_1().min_w_0().children(shown.iter().map(|&k| {
                            popover_window_line(window_short(&card.limits[k], t), windows[k], t)
                        })),
                    ))
            })),
            None => row()
                .gap(px(10.0))
                .child(plan_ring(&windows, 40.0, t))
                .child(
                    col().flex_1().min_w_0().children(
                        card.limits
                            .iter()
                            .zip(&windows)
                            .map(|(lim, w)| popover_window_line(lim.label.clone().into(), *w, t)),
                    ),
                ),
        })
}

fn popover_window_line(label: SharedString, (v, l): (f32, u8), t: Theme) -> Div {
    row()
        .text_size(px(12.0))
        .line_height(px(17.0))
        .text_color(t.c("text-secondary"))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .ml(px(6.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(percent_color(l, t))
                .child(format!("{:.0}%", v * 100.0)),
        )
}

/// "5 hours" or "7 days" for a pooled window, whose pool already names the models.
fn window_short(lim: &crate::usage_live::PlanLimit, t: Theme) -> SharedString {
    if lim.window.starts_with("five_hour") {
        t.tr("5 hours", "5 小时").into()
    } else if lim.window.starts_with("seven_day") {
        t.tr("7 days", "7 天").into()
    } else {
        lim.label.clone().into()
    }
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

fn render_live_figures(
    snapshot: &UsageSnapshot,
    figures: &FiguresSummary,
    before: Option<&FiguresSummary>,
    days: &[DayAggregate],
    scope: LiveScope,
    narrow: bool,
    t: Theme,
) -> Div {
    let used = figures.active_days > 0;
    // shortcut: one bar per day even for Today, the web page uses hours there; upgrade with hour sums.
    let in_range: Vec<&DayAggregate> = days
        .iter()
        .filter(|d| d.day_ms >= snapshot.range_from && d.day_ms < snapshot.range_to)
        .collect();
    let caption = if t.zh {
        format!("最近 {} 天", in_range.len().max(1))
    } else {
        format!("Last {} days", in_range.len().max(1))
    };
    let p = &figures.parts;
    let total_tok = figures.total_tokens;

    // Token mix: the five parts in order, 1.5 apart.
    let comp_bar = {
        let parts = [
            (p.cache_read, "part-cache-read"),
            (p.cache_write, "part-cache-write"),
            (p.input, "part-input"),
            (p.output, "part-output"),
            (p.reasoning, "part-reasoning"),
        ];
        let mut bar = row().w(px(96.0)).h(px(6.0)).mb(px(11.0)).gap(px(1.5));
        if total_tok > 0.0 {
            for (v, token) in parts {
                if v > 0.0 {
                    bar = bar.child(
                        div()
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
        &in_range,
        |d| d.total_tokens,
        format_tokens_compact,
        t,
    );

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
    let req_bars = render_mini_bars(
        "live-usg-mini-req",
        &in_range,
        |d| if is_turns { d.parts.turns } else { d.parts.requests } as f64,
        |v| format_count_compact(v as u64),
        t,
    );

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
    let cost_bars = render_mini_bars(
        "live-usg-mini-cost",
        &in_range,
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
            "Activity01Icon",
            t.tr("Total tokens", "总 Token 数"),
            caption.clone(),
            tok_val,
            tok_hint,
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
            req_hint,
            req_bars,
            t,
        ))
        .child(live_figure_card(
            "Coins01Icon",
            t.tr("Estimated API cost", "估算 API 费用"),
            caption,
            cost_val,
            cost_hint,
            cost_bars,
            t,
        ))
        .child(live_figure_card(
            "DatabaseIcon",
            t.tr("From cache", "来自缓存"),
            t.tr("Token mix", "Token 构成").to_string(),
            cache_val,
            cache_hint,
            comp_bar,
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

    let days = snapshot
        .starts
        .iter()
        .filter(|d| **d >= snapshot.range_from && **d < snapshot.range_to)
        .count()
        .max(1);
    let meta = if t.zh {
        format!("最近 {days} 天")
    } else {
        format!("Last {days} days")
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
                let tip: SharedString =
                    format!("{} · {}", hour_text(h), format_metric_value(*v, metric)).into();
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

fn live_figure_card(
    icon_name: &'static str,
    label: &'static str,
    caption: String,
    value: String,
    hint: String,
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
                .truncate()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(t.c("text-tertiary"))
                .child(hint),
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

fn format_metric_value(value: f64, metric: LiveMetric) -> String {
    match metric {
        LiveMetric::Tokens => format_tokens_compact(value),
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
fn render_trend_plot(
    snapshot: &UsageSnapshot,
    bars: &[TrendBucket],
    max_val: f64,
    avg: f64,
    metric: LiveMetric,
    unit: TrendUnit,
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
                    .child(format_metric_value(tick, metric)),
            );
        tick += step;
    }

    let peak_idx = bars
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total.total_cmp(&b.1.total))
        .map(|(i, _)| i);
    let label_stride = (bars.len() / 7).max(1);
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
        for agent_id in snapshot.summary.agents.iter().rev() {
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
        let show_label =
            i == last_idx || (i % label_stride == 0 && last_idx - i >= label_stride.div_ceil(2));
        let label = bucket.label.clone();
        let tip: SharedString = trend_tip(snapshot, bucket, metric).into();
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
                .when(bucket.total > 0.0, |el| {
                    el.hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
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
                                    .child(format_metric_value(bucket.total, metric)),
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
                            .text_color(if i == last_idx {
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

    if avg > 0.0 {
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
fn trend_tip(snapshot: &UsageSnapshot, bucket: &TrendBucket, metric: LiveMetric) -> String {
    let mut parts = vec![bucket.label.clone()];
    let shown: Vec<(&String, f64)> = snapshot
        .summary
        .agents
        .iter()
        .filter_map(|a| bucket.by_agent.get(a).map(|v| (a, *v)))
        .filter(|(_, v)| *v > 0.0)
        .collect();
    for (agent, v) in &shown {
        parts.push(format!(
            "{} {}",
            display_agent_name(agent, &snapshot.agent_names),
            format_metric_value(*v, metric)
        ));
    }
    if shown.len() > 1 {
        parts.push(format!("Σ {}", format_metric_value(bucket.total, metric)));
    }
    parts.join(" · ")
}

/// "Busiest 11/17 · 2 of 3 days active", with the weekend key at the right in a chart of days.
fn trend_footer(
    bars: &[TrendBucket],
    metric: LiveMetric,
    unit: TrendUnit,
    t: Theme,
) -> Option<Div> {
    let busiest = bars
        .iter()
        .filter(|b| b.total > 0.0)
        .max_by(|a, b| a.total.total_cmp(&b.total))?;
    let active = bars.iter().filter(|b| b.total > 0.0).count();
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
        format!("活跃 {active}/{} {period}", bars.len())
    } else {
        format!("{active} of {} {period} active", bars.len())
    };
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
                        format_metric_value(busiest.total, metric)
                    ))),
            )
            .child(active_text)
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
            agent_id: "a".into(),
            harness_id: "antigravity".into(),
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
                    pool: p.map(str::to_owned),
                })
                .collect(),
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
