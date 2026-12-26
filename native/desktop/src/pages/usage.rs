mod demo;
mod export;
mod live;
mod plugin_cards;
mod tiles;

use gpui::{AnyElement, Div, FontWeight, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;

use super::kit::action_btn;
use crate::{
    Workbench,
    ui::{SCROLLBAR_WIDTH, col, icon, row},
};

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
    preview: Option<Box<demo::Preview>>,
    limit_view: LimitView,
    breakdown_dim: BreakdownDim,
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

const USAGE_MAX: f32 = 1160.0;

impl Workbench {
    pub(crate) fn render_usage_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() || (self.demo && self.has_live_sessions()) {
            return self.render_usage_dashboard(width, height, window, cx);
        }
        div()
            .id("usage-empty-scroll")
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(self.theme.c("bg-app"))
            .pl(px(20.0))
            .pr(px(20.0 + SCROLLBAR_WIDTH))
            .py(px(18.0))
            .overflow_y_scrollbar()
            .child(self.render_usage_first_run(cx))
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
            .max_w(px(USAGE_MAX))
            .mx_auto()
            .gap(px(12.0))
            .child(plan)
            .child(empty)
    }
}
