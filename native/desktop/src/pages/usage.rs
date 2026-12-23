mod live;
mod plugin_cards;

use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    AnyElement, Div, FontWeight, Hsla, LineCap, PathBuilder, SharedString, div, point, prelude::*,
    px,
};
use gpui_component::scroll::ScrollableElement as _;

use super::kit::{
    action_btn, chip_btn, mix, pill_badge, px_val, seg_btn, seg_track, status_dot, stroke_arc_path,
    surface_card,
};
use crate::{
    Workbench,
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum UsageRange {
    Today,
    #[default]
    Days7,
    Days30,
    Days90,
}

impl UsageRange {
    const ALL: [Self; 4] = [Self::Today, Self::Days7, Self::Days30, Self::Days90];

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Today => t.tr("Today", "今日"),
            Self::Days7 => "7d",
            Self::Days30 => "30d",
            Self::Days90 => "90d",
        }
    }

    fn scale(self) -> f32 {
        match self {
            Self::Today => 1.0,
            Self::Days7 => 6.45,
            Self::Days30 => 24.9,
            Self::Days90 => 68.4,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum UsageMetric {
    #[default]
    Tokens,
    Cost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LimitView {
    #[default]
    Used,
    Left,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BreakdownDim {
    #[default]
    Model,
    Project,
    Agent,
    TokenType,
}

#[derive(Default)]
pub(crate) struct UsageState {
    range: UsageRange,
    metric: UsageMetric,
    limit_view: LimitView,
    breakdown_dim: BreakdownDim,
    agent_filter: Option<&'static str>,
    project_filter: Option<String>,
    selected_heat_day: Option<(usize, usize)>,
    pub(super) plugin_cards: super::overview::plugin_cards::PluginCardsState,
}

impl UsageState {
    pub(crate) fn is_left_view(&self) -> bool {
        self.limit_view == LimitView::Left
    }

    pub(crate) fn set_left_view(&mut self, left: bool) {
        self.limit_view = if left {
            LimitView::Left
        } else {
            LimitView::Used
        };
    }
}

struct LimitGaugeSpec {
    mark: &'static str,
    provider_name: &'static str,
    tier: &'static str,
    used_5h: f32,
    used_7d: f32,
    reset_text: &'static str,
}

// GPUI overlays the scrollbar. Keep the same stable gutter and container width as .k-u.
const USAGE_SIDE: f32 = 20.0;

impl Workbench {
    pub(crate) fn render_usage_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            return self.render_live_usage_page(width, height, window, cx);
        }

        let t = self.theme;
        let page = div()
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .pl(px(USAGE_SIDE))
            .pr(px(USAGE_SIDE + SCROLLBAR_WIDTH))
            .pb(px(24.0));

        if !self.has_live_sessions() {
            return page
                .id("usage-empty-scroll")
                .overflow_y_scrollbar()
                .child(self.render_usage_first_run(cx))
                .into_any_element();
        }

        let container_width = width - SCROLLBAR_WIDTH;
        let inner = (container_width - 2.0 * USAGE_SIDE).min(1200.0);
        let narrow = container_width <= 940.0;
        let small = container_width < 680.0;
        self.sync_usage_plugin_cards(cx);
        let header = self.render_usage_header(cx);
        let plan_limits = self.render_plan_limits(container_width <= 600.0, cx);
        let figures = self.render_usage_figures(narrow);

        let charts_row = if narrow {
            col()
                .gap(px(12.0))
                .child(self.render_trend_card(cx))
                .child(self.render_breakdown_card(cx))
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(div().flex_1().min_w_0().child(self.render_trend_card(cx)))
                .child(
                    div()
                        .w(px(384.0))
                        .flex_none()
                        .child(self.render_breakdown_card(cx)),
                )
        };

        let activity_row = if narrow {
            col()
                .gap(px(12.0))
                .child(self.render_activity_card(small, cx))
                .child(self.render_time_of_day_card())
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_activity_card(small, cx)),
                )
                .child(
                    div()
                        .w(px(384.0))
                        .flex_none()
                        .child(self.render_time_of_day_card()),
                )
        };

        let plugin_cards = self.render_usage_plugin_cards(inner, cx);

        let footnote = row()
            .gap(px(6.0))
            .text_size(px(11.5))
            .line_height(px(16.0))
            .text_color(t.c("text-tertiary"))
            .child(icon("InformationCircleIcon", 13.0, t.c("text-tertiary")))
            .child(t.tr(
                "Local preview figures · estimated from public API token rates; no live account signed in.",
                "本地预览样例数据 · 按公开 API 单价折算估算，当前未登录或读取真实订阅账号。",
            ));

        page.id("usage-main-scroll")
            .overflow_y_scrollbar()
            .child(
                col()
                    .w_full()
                    .max_w(px(1200.0))
                    .mx_auto()
                    .gap(px(12.0))
                    .child(header)
                    .child(plan_limits)
                    .child(figures)
                    .child(charts_row)
                    .child(activity_row)
                    .when_some(plugin_cards, |el, cards| el.child(cards))
                    .child(footnote),
            )
            .into_any_element()
    }

    fn render_usage_first_run(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let scan = t.tr("Count usage on this computer", "统计本机用量");

        let plan = col()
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

        let empty = col()
            .w_full()
            .items_center()
            .mt(px(16.0))
            .px(px(24.0))
            .py(px(48.0))
            .rounded(px(12.0))
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), t.c("border-subtle"))
                .spread_radius(px(0.5))
                .inset()])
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
                    // GPUI has no text-wrap: balance. Keep the Chinese copy at 27 em.
                    .max_w(px(if t.zh { 27.0 * 13.0 } else { 430.0 }))
                    .whitespace_normal()
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Kettu counts the tokens of every turn it runs from now on. To include what the agents used before, and in a terminal, count from their logs on this computer.",
                        "从现在起，Kettu 会记下它运行的每一轮对话的 token。要算上安装前和在终端里的使用，可以从本机的智能体日志统计。",
                    )),
            )
            .child(
                action_btn("usage-scan-local-logs", None, scan, true, t)
                    .role(gpui::Role::Button)
                    .aria_label(scan)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .mt(px(18.0))
                    .max_w_full()
                    .rounded(px(6.0))
                    .text_size(px(13.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notice(
                            this.theme.tr(
                                "Local preview: scanning ~/.claude and ~/.codex logs requires the local agent host.",
                                "本地预览：读取本机智能体历史日志需要连接本地主机（预览模式不访问用户目录）。",
                            ),
                            cx,
                        );
                    })),
            );

        col()
            .w_full()
            .max_w(px(1200.0))
            .mx_auto()
            .child(
                row()
                    .h(px(52.0))
                    .text_size(px(14.0))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Usage", "用量")),
            )
            .child(col().pt(px(4.0)).gap(px(12.0)).child(plan).child(empty))
    }

    fn render_usage_header(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let range = self.pages.usage.range;
        let metric = self.pages.usage.metric;
        let agent_flt = self.pages.usage.agent_filter;
        let proj_flt = self.pages.usage.project_filter.clone();
        let projects = self.live_projects();

        // Top 52px bar (.k-u__bar)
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
                    .child(pill_badge(
                        t.tr("Preview sample", "预览样例"),
                        t.c("bg-subtle"),
                        t.c("text-tertiary"),
                    )),
            )
            .child(
                action_btn(
                    "usg-export-csv",
                    Some("Download04Icon"),
                    t.tr("Export CSV", "导出 CSV"),
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.notice(
                        this.theme.tr(
                            "Local preview: CSV export requires host file dialog access.",
                            "本地预览：导出 CSV 文件需要接入主机文件系统。",
                        ),
                        cx,
                    );
                })),
            );

        // Second row toolbar (.k-u__toolbar)
        let mut filters = row().flex_wrap().gap(px(6.0)).child(
            chip_btn(
                "usg-ag-all",
                t.tr("All agents", "全部智能体"),
                agent_flt.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.usage.agent_filter = None;
                cx.notify();
            })),
        );

        for (ag_i, (mark, name)) in [
            ("ClaudeMark", "Claude Code"),
            ("CodexMark", "Codex"),
            ("OpenCodeMark", "OpenCode"),
        ]
        .into_iter()
        .enumerate()
        {
            filters = filters.child(
                chip_btn(("usg-ag", ag_i), name, agent_flt == Some(mark), t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.pages.usage.agent_filter =
                            if this.pages.usage.agent_filter == Some(mark) {
                                None
                            } else {
                                Some(mark)
                            };
                        cx.notify();
                    },
                )),
            );
        }

        if !projects.is_empty() {
            let proj_lbl: SharedString = match &proj_flt {
                Some(p) => format!("{}: {}", t.tr("Project", "项目"), p).into(),
                None => t.tr("All projects", "全部项目").into(),
            };
            filters = filters.child(
                chip_btn("usg-proj-cycle", proj_lbl, proj_flt.is_some(), t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let next = match &this.pages.usage.project_filter {
                            None => projects.first().cloned(),
                            Some(cur) => {
                                let pos = projects.iter().position(|p| p == cur);
                                pos.and_then(|i| projects.get(i + 1).cloned())
                            }
                        };
                        this.pages.usage.project_filter = next;
                        cx.notify();
                    },
                )),
            );
        }

        let metric_seg = seg_track(t)
            .child(
                seg_btn(
                    "usg-met-tok",
                    t.tr("Tokens", "Token"),
                    None,
                    metric == UsageMetric::Tokens,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.metric = UsageMetric::Tokens;
                    cx.notify();
                })),
            )
            .child(
                seg_btn(
                    "usg-met-cost",
                    t.tr("Est. cost", "估算费用"),
                    None,
                    metric == UsageMetric::Cost,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pages.usage.metric = UsageMetric::Cost;
                    cx.notify();
                })),
            );

        let mut range_seg = seg_track(t);
        for (r_i, r) in UsageRange::ALL.into_iter().enumerate() {
            range_seg = range_seg.child(
                seg_btn(("usg-rng", r_i), r.label(t), None, range == r, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.pages.usage.range = r;
                        cx.notify();
                    },
                )),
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

        if agent_flt.is_some() || proj_flt.is_some() {
            wrap = wrap.child(
                row()
                    .justify_between()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-selected"))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("FilterIcon", 12.0, t.c("info")))
                            .child(
                                div()
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Filtered view active", "已启用筛选视图")),
                            ),
                    )
                    .child(
                        div()
                            .id("usg-clear-drill")
                            .cursor_pointer()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("info"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pages.usage.agent_filter = None;
                                this.pages.usage.project_filter = None;
                                cx.notify();
                            }))
                            .child(t.tr("Reset filters", "重置筛选")),
                    ),
            );
        }

        wrap
    }

    fn usage_filter_factor(&self) -> f32 {
        let ag_factor = match self.pages.usage.agent_filter {
            None => 1.0,
            Some("ClaudeMark") => 0.62,
            Some("CodexMark") => 0.29,
            _ => 0.09,
        };
        let proj_factor = match &self.pages.usage.project_filter {
            None => 1.0,
            Some(p) if p.contains("habit") => 0.71,
            Some(_) => 0.29,
        };
        ag_factor * proj_factor
    }

    fn render_plan_limits(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let view = self.pages.usage.limit_view;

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
                            .child(t.tr(
                                "Sample window · Outer 5h · Inner 7d",
                                "预览样例窗口 · 外环 5h · 内环 7d",
                            )),
                    ),
            )
            .child(
                seg_track(t)
                    .child(
                        seg_btn(
                            "usg-lim-used",
                            t.tr("Used", "已用"),
                            None,
                            view == LimitView::Used,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.usage.limit_view = LimitView::Used;
                            this.set_limit_display(false);
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "usg-lim-left",
                            t.tr("Left", "剩余"),
                            None,
                            view == LimitView::Left,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.usage.limit_view = LimitView::Left;
                            this.set_limit_display(true);
                            cx.notify();
                        })),
                    ),
            );

        let claude_card = render_provider_limit_gauge(
            LimitGaugeSpec {
                mark: "ClaudeMark",
                provider_name: "Claude Code",
                tier: t.tr("Sample", "预览样例"),
                used_5h: 0.42,
                used_7d: 0.61,
                reset_text: t.tr(
                    "5h resets in 1h 42m · 7d Thu 09:00",
                    "5h 窗口 1小时42分后重置 · 7d 周四 09:00",
                ),
            },
            view,
            t,
        );
        let codex_card = render_provider_limit_gauge(
            LimitGaugeSpec {
                mark: "CodexMark",
                provider_name: "Codex",
                tier: t.tr("Sample", "预览样例"),
                used_5h: 0.19,
                used_7d: 0.34,
                reset_text: t.tr(
                    "5h resets in 3h 15m · 7d Sat 00:00",
                    "5h 窗口 3小时15分后重置 · 7d 周六 00:00",
                ),
            },
            view,
            t,
        );

        let gauges = if narrow {
            col().gap(px(10.0)).child(claude_card).child(codex_card)
        } else {
            row()
                .items_stretch()
                .gap(px(12.0))
                .child(claude_card)
                .child(codex_card)
        };

        surface_card(t)
            .p(px(15.0))
            .gap(px(12.0))
            .child(head)
            .child(gauges)
    }

    fn render_usage_figures(&self, narrow: bool) -> Div {
        let t = self.theme;
        let factor = self.pages.usage.range.scale() * self.usage_filter_factor();
        let total_k = (995.0 * factor).round();
        let cost_usd = 4.82 * factor;
        let live_sessions = self.live_session_indices().len();
        let turns =
            ((live_sessions as f32 * 4.0) * self.pages.usage.range.scale().sqrt()).round() as usize;

        let comp_bar = row()
            .w_full()
            .h(px(6.0))
            .gap(px(2.0))
            .rounded(px(3.0))
            .overflow_hidden()
            .child(div().w(gpui::relative(0.54)).h_full().bg(t.c("series-1")))
            .child(div().w(gpui::relative(0.24)).h_full().bg(t.c("series-2")))
            .child(div().w(gpui::relative(0.12)).h_full().bg(t.c("series-3")))
            .child(div().w(gpui::relative(0.10)).h_full().bg(t.c("series-4")));

        let mini_bars = row().items_end().h(px(16.0)).gap(px(3.0)).children(
            [0.38_f32, 0.55, 0.48, 0.72, 0.64, 0.88, 1.0]
                .into_iter()
                .map(|h| {
                    div()
                        .flex_1()
                        .h(px((16.0 * h).max(3.0)))
                        .rounded(px(2.0))
                        .bg(t.c("series-1").opacity(0.45 + 0.55 * h))
                }),
        );

        let cache_bar = row()
            .w_full()
            .h(px(6.0))
            .rounded(px(3.0))
            .bg(t.c("bg-subtle"))
            .overflow_hidden()
            .child(div().w(gpui::relative(0.84)).h_full().bg(t.c("series-3")));

        let active_bar = row().gap(px(4.0)).children((0..7).map(|i| {
            div().flex_1().h(px(6.0)).rounded(px(2.0)).bg(if i < 6 {
                t.c("series-2")
            } else {
                t.c("bg-subtle")
            })
        }));

        div()
            .grid()
            .grid_cols(if narrow { 2 } else { 4 })
            .gap(px(12.0))
            .child(figure_card(
                "DatabaseIcon",
                t.tr("Total tokens", "总 Token 数"),
                format_tokens_k(total_k),
                t.tr(
                    "54% cache read · 24% input · 22% out",
                    "54% 缓存读取 · 24% 输入 · 22% 输出",
                ),
                comp_bar,
                t,
            ))
            .child(figure_card(
                "Coins01Icon",
                t.tr("Estimated API cost", "估算 API 费用"),
                format!("${cost_usd:.2}"),
                t.tr(
                    "Sample estimate · +12% vs prior",
                    "预览估算 · 较上一周期 +12%",
                ),
                mini_bars,
                t,
            ))
            .child(figure_card(
                "Activity01Icon",
                t.tr("Cache hit rate", "提示词缓存命中率"),
                "84.2%".to_string(),
                t.tr(
                    "Saved ~68% vs uncached input",
                    "较无缓存节省约 68% 输入开销",
                ),
                cache_bar,
                t,
            ))
            .child(figure_card(
                "ArrowUpRight01Icon",
                t.tr("Active sessions & turns", "活跃会话与轮次"),
                format!("{} / {}", live_sessions, turns.max(live_sessions)),
                t.tr(
                    "Non-archived sessions · sample turns",
                    "非归档会话 · 合成示例轮次",
                ),
                active_bar,
                t,
            ))
    }

    fn render_trend_card(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let metric = self.pages.usage.metric;
        let agent_flt = self.pages.usage.agent_filter;
        let labels: &[&str] = match self.pages.usage.range {
            UsageRange::Today => &["09h", "11h", "13h", "15h", "17h", "19h", "21h"],
            UsageRange::Days7 => &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
            UsageRange::Days30 => &["W1", "W1+", "W2", "W2+", "W3", "W3+", "W4"],
            UsageRange::Days90 => &["M1", "M1+", "M2", "M2+", "M3", "M3+", "Now"],
        };
        let buckets: [(f32, f32, f32); 7] = [
            (0.36, 0.16, 0.05),
            (0.52, 0.21, 0.06),
            (0.44, 0.25, 0.08),
            (0.68, 0.22, 0.07),
            (0.58, 0.28, 0.09),
            (0.41, 0.14, 0.04),
            (0.62, 0.29, 0.09),
        ];

        let legend = row().flex_wrap().gap(px(10.0)).children(
            [
                ("ClaudeMark", "Claude Code", t.c("series-1")),
                ("CodexMark", "Codex", t.c("series-2")),
                ("OpenCodeMark", "OpenCode", t.c("series-3")),
            ]
            .into_iter()
            .enumerate()
            .map(|(leg_i, (mark, lbl, color))| {
                let dimmed = agent_flt.is_some_and(|f| f != mark);
                row()
                    .id(("usg-trd-leg", leg_i))
                    .gap(px(5.0))
                    .cursor_pointer()
                    .opacity(if dimmed { 0.4 } else { 1.0 })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages.usage.agent_filter =
                            if this.pages.usage.agent_filter == Some(mark) {
                                None
                            } else {
                                Some(mark)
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
            }),
        );

        let bar_h_max = 136.0_f32;
        let line_color = t.c("border-strong");

        let mut bars_row = row()
            .relative()
            .items_end()
            .h(px(bar_h_max + 22.0))
            .pt(px(10.0))
            .gap(px(10.0))
            .child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, _, window, _| {
                        let ox = px_val(bounds.origin.x);
                        let oy = px_val(bounds.origin.y) + px_val(bounds.size.height) * 0.42;
                        let w = px_val(bounds.size.width);
                        let mut b = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(3.0)]);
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

        for (i, &(c1, c2, c3)) in buckets.iter().enumerate() {
            let v1 = if agent_flt.is_none_or(|f| f == "ClaudeMark") {
                c1
            } else {
                0.0
            };
            let v2 = if agent_flt.is_none_or(|f| f == "CodexMark") {
                c2
            } else {
                0.0
            };
            let v3 = if agent_flt.is_none_or(|f| f == "OpenCodeMark") {
                c3
            } else {
                0.0
            };
            bars_row = bars_row.child(
                col()
                    .flex_1()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        col()
                            .justify_end()
                            .w_full()
                            .max_w(px(34.0))
                            .h(px(bar_h_max))
                            .gap(px(1.5))
                            .when(v3 > 0.0, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .h(px((bar_h_max * v3).max(3.0)))
                                        .rounded_t(px(4.0))
                                        .bg(t.c("series-3")),
                                )
                            })
                            .when(v2 > 0.0, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .h(px((bar_h_max * v2).max(3.0)))
                                        .rounded_t(px(if v3 == 0.0 { 4.0 } else { 1.0 }))
                                        .bg(t.c("series-2")),
                                )
                            })
                            .when(v1 > 0.0, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .h(px((bar_h_max * v1).max(3.0)))
                                        .rounded_t(px(if v2 == 0.0 && v3 == 0.0 {
                                            4.0
                                        } else {
                                            1.0
                                        }))
                                        .rounded_b(px(3.0))
                                        .bg(t.c("series-1")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .line_height(px(14.0))
                            .text_color(t.c("text-tertiary"))
                            .child(labels[i]),
                    ),
            );
        }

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
                            .child(if metric == UsageMetric::Tokens {
                                t.tr("Daily token trend", "Token 趋势与均值线")
                            } else {
                                t.tr("Estimated cost trend", "估算费用趋势与均值线")
                            }),
                    )
                    .child(legend),
            )
            .child(bars_row)
    }

    fn render_breakdown_card(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let dim = self.pages.usage.breakdown_dim;
        let scale = self.pages.usage.range.scale() * self.usage_filter_factor();
        let projects = self.live_projects();

        let slices: Vec<(String, f32, Hsla)> = match dim {
            BreakdownDim::Model => vec![
                ("claude-sonnet-4-5".into(), 0.52, t.c("series-1")),
                ("gpt-5.2-codex".into(), 0.29, t.c("series-2")),
                ("claude-opus-4-5".into(), 0.10, t.c("series-4")),
                ("qwen3-coder".into(), 0.09, t.c("series-3")),
            ],
            BreakdownDim::Project => {
                if projects.len() >= 2 {
                    vec![
                        (projects[0].clone(), 0.71, t.c("series-1")),
                        (projects[1].clone(), 0.29, t.c("series-2")),
                    ]
                } else if let Some(first) = projects.first() {
                    vec![(first.clone(), 1.0, t.c("series-1"))]
                } else {
                    vec![(t.tr("No project", "无项目").into(), 1.0, t.c("series-1"))]
                }
            }
            BreakdownDim::Agent => vec![
                ("Claude Code".into(), 0.62, t.c("series-1")),
                ("Codex".into(), 0.29, t.c("series-2")),
                ("OpenCode".into(), 0.09, t.c("series-3")),
            ],
            BreakdownDim::TokenType => vec![
                (t.tr("Cache read", "缓存读取").into(), 0.54, t.c("series-1")),
                (t.tr("Input", "输入").into(), 0.24, t.c("series-2")),
                (
                    t.tr("Cache write", "缓存写入").into(),
                    0.12,
                    t.c("series-3"),
                ),
                (t.tr("Output", "输出").into(), 0.10, t.c("series-4")),
            ],
        };

        let tabs = seg_track(t)
            .flex_wrap()
            .child(
                seg_btn(
                    "usg-bd-mod",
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
                    "usg-bd-proj",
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
                    "usg-bd-ag",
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
                    "usg-bd-type",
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

        let arc_data: Vec<(f32, Hsla)> = slices.iter().map(|(_, s, c)| (*s, *c)).collect();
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
                    for &(share, color) in &arc_data {
                        let sweep = (TAU * share - 0.06).max(0.03);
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
        for (i, (name, share, color)) in slices.iter().enumerate() {
            let row_name = name.clone();
            let val_str = if self.pages.usage.metric == UsageMetric::Tokens {
                format_tokens_k((995.0 * scale * share).round())
            } else {
                format!("${:.2}", 4.82 * scale * share)
            };
            table = table.child(
                row()
                    .id(("usg-bd-row", i))
                    .justify_between()
                    .px(px(7.0))
                    .py(px(4.5))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if dim == BreakdownDim::Project {
                            this.pages.usage.project_filter = Some(row_name.clone());
                            cx.notify();
                        } else if dim == BreakdownDim::Agent {
                            let mark = match row_name.as_str() {
                                "Claude Code" => Some("ClaudeMark"),
                                "Codex" => Some("CodexMark"),
                                _ => Some("OpenCodeMark"),
                            };
                            this.pages.usage.agent_filter = mark;
                            cx.notify();
                        }
                    }))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(7.0))
                            .child(status_dot(*color, 7.5))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .text_color(t.c("text-primary"))
                                    .child(name.clone()),
                            ),
                    )
                    .child(
                        row()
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
                                    .child(format!("{:.0}%", share * 100.0)),
                            ),
                    ),
            );
        }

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
                            .child(t.tr("Breakdown", "用量构成")),
                    )
                    .child(tabs),
            )
            .child(row().items_center().gap(px(12.0)).child(donut).child(table))
    }

    fn render_activity_card(&self, small: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let weeks = if small { 22_usize } else { 28_usize };
        let cell_px = if small { 9.5 } else { 11.0 };
        let sel = self.pages.usage.selected_heat_day;
        let base_cell = t.c("heat-0");
        let peak_cell = t.c("series-1");

        let mut grid = row().gap(px(3.0)).overflow_hidden();
        for w in 0..weeks {
            let mut week_col = col().gap(px(3.0));
            for d in 0..7_usize {
                let hash = ((w * 13 + d * 7 + 5) % 11) as f32 / 10.0;
                let intensity = if (d == 5 || d == 6) && w % 3 != 0 {
                    0.0
                } else {
                    hash
                };
                let fill = if intensity <= 0.12 {
                    base_cell
                } else {
                    mix(base_cell, peak_cell, (intensity * 0.92).clamp(0.22, 0.95))
                };
                let is_sel = sel == Some((w, d));
                week_col = week_col.child(
                    div()
                        .id(("usg-heat", w * 7 + d))
                        .w(px(cell_px))
                        .h(px(cell_px))
                        .rounded(px(2.5))
                        .bg(fill)
                        .cursor_pointer()
                        .when(is_sel, |el| el.border_1().border_color(t.c("text-primary")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pages.usage.selected_heat_day = Some((w, d));
                            cx.notify();
                        })),
                );
            }
            grid = grid.child(week_col);
        }

        let subtitle: SharedString = if let Some((w, d)) = sel {
            let tok = ((w * 13 + d * 7 + 5) % 11) * 142;
            format!(
                "{} W{}·D{}: {}K tokens",
                t.tr("Sample day", "预览日"),
                w + 1,
                d + 1,
                tok
            )
            .into()
        } else {
            t.tr(
                "Sample heatmap · click any cell to inspect",
                "预览活跃热力图 · 点击格子查看当日",
            )
            .into()
        };

        let legend = row()
            .gap(px(4.0))
            .text_size(px(11.0))
            .line_height(px(14.0))
            .text_color(t.c("text-tertiary"))
            .child(t.tr("Less", "少"))
            .children([0.0_f32, 0.28, 0.55, 0.88].into_iter().map(|lv| {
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
                                    .child(t.tr("Activity", "活跃日历")),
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

    fn render_time_of_day_card(&self) -> Div {
        let t = self.theme;
        let hours: [f32; 24] = [
            0.08, 0.04, 0.02, 0.0, 0.0, 0.02, 0.06, 0.14, 0.28, 0.52, 0.78, 0.86, 0.44, 0.72, 0.94,
            1.0, 0.88, 0.66, 0.38, 0.42, 0.54, 0.48, 0.26, 0.14,
        ];

        let bars = row()
            .items_end()
            .h(px(82.0))
            .gap(px(3.0))
            .children(hours.into_iter().map(|v| {
                div()
                    .flex_1()
                    .h(px((74.0 * v).max(3.0)))
                    .rounded_t(px(2.5))
                    .bg(if v > 0.75 {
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
                            .child(t.tr("Time of day", "时段分布")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Peak 14:00–17:00", "高峰 14:00–17:00")),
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
}

fn render_provider_limit_gauge(spec: LimitGaugeSpec, view: LimitView, t: Theme) -> Div {
    let val_5h = if view == LimitView::Used {
        spec.used_5h
    } else {
        (1.0 - spec.used_5h).clamp(0.0, 1.0)
    };
    let val_7d = if view == LimitView::Used {
        spec.used_7d
    } else {
        (1.0 - spec.used_7d).clamp(0.0, 1.0)
    };
    let ring_color = |used: f32| {
        if used >= 0.9 {
            t.c("limit-bad")
        } else if used >= 0.7 {
            t.c("limit-warn")
        } else {
            t.c("limit-ok")
        }
    };
    let c_outer = ring_color(spec.used_5h);
    let c_inner = ring_color(spec.used_7d);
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
                    if let Some(fg_o) =
                        stroke_arc_path(center, 24.0, -FRAC_PI_2, TAU * val_5h, 4.5, LineCap::Round)
                    {
                        window.paint_path(fg_o, c_outer);
                    }
                    if let Some(bg_i) =
                        stroke_arc_path(center, 16.5, -FRAC_PI_2, TAU - 0.01, 4.0, LineCap::Round)
                    {
                        window.paint_path(bg_i, track_c);
                    }
                    if let Some(fg_i) =
                        stroke_arc_path(center, 16.5, -FRAC_PI_2, TAU * val_7d, 4.0, LineCap::Round)
                    {
                        window.paint_path(fg_i, c_inner);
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
                .child(format!("{:.0}%", val_5h * 100.0)),
        );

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
                .child(
                    row()
                        .gap(px(6.0))
                        .child(icon(spec.mark, 14.5, agent_mark_color(spec.mark, t)))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(18.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(spec.provider_name),
                        )
                        .child(
                            div()
                                .px(px(5.5))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .text_color(t.c("text-tertiary"))
                                .child(spec.tier),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(t.c("text-secondary"))
                        .child(format!(
                            "5h: {:.0}% · 7d: {:.0}%",
                            val_5h * 100.0,
                            val_7d * 100.0
                        )),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .text_color(t.c("text-tertiary"))
                        .child(spec.reset_text),
                ),
        )
}

fn figure_card(
    icon_name: &'static str,
    label: &'static str,
    value: String,
    hint: &'static str,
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

fn format_tokens_k(k: f32) -> String {
    if k >= 1000.0 {
        format!("{:.2}M", k / 1000.0)
    } else {
        format!("{:.0}K", k)
    }
}
