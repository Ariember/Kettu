//! Review stages and Panorama rows for Bot work requests, Bot authorizations,
//! Routines, and source-enriched live sessions in Global Overview.

use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;

use super::facts::{
    OverviewBotAttention, OverviewBotAttentionKind, OverviewOpenTarget, OverviewRoutineAttention,
    OverviewRowSource, format_overview_source_label, resolve_session_source,
};
use crate::{
    Page, Workbench,
    bots_live::bot_status_label,
    host::live::mark,
    inbox_live::format_inbox_timestamp,
    pages::kit::{action_btn, agent_display_name, kbd_cap, pill_badge, status_dot, surface_card},
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};

impl Workbench {
    pub(super) fn render_live_bot_attention_stage(
        &self,
        att: &OverviewBotAttention,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ready = self.services_ready();
        let agent_ic = mark(&att.agent_id);
        let agent_lbl = agent_display_name(agent_ic);
        let primary_target = att.open_target();
        let chat_target = OverviewOpenTarget::BotChat {
            bot_id: att.bot_id.clone(),
            chat_id: None,
        };

        let (badge_lbl, badge_bg, badge_fg, summary_text, primary_lbl, meta_extra) = match &att.kind
        {
            OverviewBotAttentionKind::WorkApproval {
                status,
                project_name,
                workspace,
                summary,
                ..
            } => {
                let is_timeout = status == "approval_timeout";
                let (bl, bbg, bfg) = if is_timeout {
                    (
                        t.tr("Approval timed out", "审批超时"),
                        t.c("danger-tint"),
                        t.c("danger"),
                    )
                } else {
                    (
                        t.tr("Bot needs approval", "Bot 等待审批"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )
                };
                let place = if *workspace {
                    t.tr("Bot workspace", "Bot 工作区").to_owned()
                } else if !project_name.trim().is_empty() {
                    project_name.clone()
                } else {
                    t.tr("No project", "无项目").to_owned()
                };
                let body = summary
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if is_timeout {
                            t.tr(
                                "This Bot work request timed out waiting for approval. Open it in the Bot workbench to retry or inspect.",
                                "该 Bot 工作请求等待审批已超时，请打开 Bot 工作台查看或重试。",
                            )
                            .to_owned()
                        } else {
                            t.tr(
                                "This Bot work request is paused waiting for your approval before continuing.",
                                "该 Bot 工作请求正等待你审批后才能继续执行。",
                            )
                            .to_owned()
                        }
                    });
                let btn = t.tr("Open Bot work", "打开 Bot 工作");
                (bl, bbg, bfg, body, btn, place)
            }
            OverviewBotAttentionKind::AuthReview {
                grant_asks,
                grant_holds,
                first_label,
            } => {
                let body = if t.zh {
                    format!(
                        "待审批访问请求：{grant_asks} 项 · 待确认授权升级：{grant_holds} 项（含「{first_label}」）。"
                    )
                } else {
                    format!(
                        "Pending access requests: {grant_asks} · Held grant upgrades: {grant_holds} (including \"{first_label}\")."
                    )
                };
                (
                    t.tr("Authorization required", "待确认授权"),
                    t.c("warning-tint"),
                    t.c("warning"),
                    body,
                    t.tr("Review in Bot Settings", "前往 Bot 设置处理"),
                    first_label.clone(),
                )
            }
        };

        let meta_line = if att.bot_handle.is_empty() {
            format!("Bot · {} · {agent_lbl} · {meta_extra}", att.bot_name)
        } else {
            format!(
                "Bot · {} (@{}) · {agent_lbl} · {meta_extra}",
                att.bot_name, att.bot_handle
            )
        };

        let target_top = primary_target.clone();
        let target_primary = primary_target;
        let header = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .min_w_0()
                    .max_w_full()
                    .gap(px(8.0))
                    .child(icon(agent_ic, 16.0, agent_mark_color(agent_ic, t)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(meta_line),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "ov-bot-open-chat",
                            Some("Message01Icon"),
                            t.tr("Bot chat", "Bot 对话"),
                            false,
                            t,
                        )
                        .flex_none()
                        .when(!ready, |el| el.opacity(0.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_overview_target(chat_target.clone(), window, cx);
                            },
                        )),
                    )
                    .child(
                        action_btn(
                            "ov-bot-open-top",
                            Some("ArrowUpRight01Icon"),
                            primary_lbl,
                            false,
                            t,
                        )
                        .flex_none()
                        .when(!ready, |el| el.opacity(0.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_overview_target(target_top.clone(), window, cx);
                            },
                        )),
                    ),
            );

        let content = col()
            .max_w(px(680.0))
            .w_full()
            .mx_auto()
            .gap(px(14.0))
            .child(header)
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(pill_badge(badge_lbl, badge_bg, badge_fg))
                    .child(pill_badge(
                        format!("Bot · {}", att.bot_name),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            )
            .child(
                div()
                    .whitespace_normal()
                    .font_family("Manrope")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(att.title.clone()),
            )
            .child(
                surface_card(t).p(px(15.0)).child(
                    div()
                        .whitespace_normal()
                        .text_size(px(t.ui))
                        .line_height(px(21.0))
                        .text_color(t.c("text-secondary"))
                        .child(summary_text),
                ),
            )
            .child(
                row()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .when(!compact, |el| el.child(kbd_cap("Enter", t)))
                    .child(
                        action_btn(
                            "ov-bot-open-primary",
                            Some("ArrowUpRight01Icon"),
                            primary_lbl,
                            true,
                            t,
                        )
                        .flex_none()
                        .when(!ready, |el| el.opacity(0.55))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_overview_target(target_primary.clone(), window, cx);
                            },
                        )),
                    ),
            );

        div()
            .id("ov-live-bot-stage-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(if compact { 16.0 } else { 28.0 }))
            .py(px(if compact { 14.0 } else { 24.0 }))
            .child(content)
            .into_any_element()
    }

    pub(super) fn render_live_routine_attention_stage(
        &self,
        rt: &OverviewRoutineAttention,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let ready = self.services_ready();
        let agent_ic = mark(&rt.agent_id);
        let agent_lbl = agent_display_name(agent_ic);
        let target_primary = rt.open_target();
        let target_detail = OverviewOpenTarget::RoutineDetail {
            routine_id: rt.routine_id.clone(),
            bot_id: rt.bot_id.clone(),
        };
        let source_lbl = format_overview_source_label(
            &OverviewRowSource::Routine {
                routine_id: rt.routine_id.clone(),
                routine_name: rt.routine_name.clone(),
                bot_id: rt.bot_id.clone(),
                bot_name: rt.bot_name.clone(),
            },
            &rt.routine_name,
            t,
        );
        let mut meta_parts = vec![agent_lbl.to_owned(), rt.project_name.clone()];
        if let Some(ts) = rt.started_at {
            meta_parts.push(format_inbox_timestamp(ts, t.zh));
        }

        let primary_lbl = if rt.session_id.is_some() {
            t.tr("Open routine run", "打开运行会话")
        } else {
            t.tr("Open routine", "打开定时任务")
        };

        let header = row()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .min_w_0()
                    .max_w_full()
                    .gap(px(8.0))
                    .child(icon("Clock01Icon", 16.0, t.c("warning")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(meta_parts.join(" · ")),
                    ),
            )
            .child(
                action_btn(
                    "ov-rt-open-detail",
                    Some("Clock01Icon"),
                    t.tr("Routine settings", "定时任务详情"),
                    false,
                    t,
                )
                .flex_none()
                .when(!ready, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_overview_target(target_detail.clone(), window, cx);
                })),
            );

        let content = col()
            .max_w(px(680.0))
            .w_full()
            .mx_auto()
            .gap(px(14.0))
            .child(header)
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(pill_badge(
                        t.tr("Waiting for approval", "等待审批"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    ))
                    .child(pill_badge(
                        source_lbl,
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            )
            .child(
                div()
                    .whitespace_normal()
                    .font_family("Manrope")
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(rt.routine_name.clone()),
            )
            .child(
                surface_card(t).p(px(15.0)).child(
                    div()
                        .whitespace_normal()
                        .text_size(px(t.ui))
                        .line_height(px(21.0))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "This scheduled routine run is paused waiting for your approval before continuing.",
                            "该定时任务的本次运行正等待你审批后才能继续执行。",
                        )),
                ),
            )
            .child(
                row()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .when(!compact, |el| el.child(kbd_cap("Enter", t)))
                    .child(
                        action_btn(
                            "ov-rt-open-primary",
                            Some("ArrowUpRight01Icon"),
                            primary_lbl,
                            true,
                            t,
                        )
                        .flex_none()
                        .when(!ready, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_overview_target(target_primary.clone(), window, cx);
                        })),
                    ),
            );

        div()
            .id("ov-live-rt-stage-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(if compact { 16.0 } else { 28.0 }))
            .py(px(if compact { 14.0 } else { 24.0 }))
            .child(content)
            .into_any_element()
    }

    /// Source-enriched live session row for Panorama (`Running now` and `Recent`), resolving
    /// real project names, Bot/Routine source badges, and canonical click routing.
    pub(super) fn render_live_pano_session_row(
        &self,
        s_idx: usize,
        s: &crate::session::Session,
        has_top_border: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let source = s.live.session_key().and_then(|sid| {
            resolve_session_source(
                sid,
                &self.live_bots.bots,
                &self.live_bots.requests,
                &self.live_routines.routines,
            )
        });
        let source_badge = source
            .as_ref()
            .map(|src| format_overview_source_label(src, &s.title, t));
        let is_bot_main = matches!(source, Some(OverviewRowSource::Bot { is_main: true, .. }));
        let proj = if is_bot_main {
            String::new()
        } else if s.project.trim().is_empty() {
            t.tr("No project", "无项目").to_owned()
        } else if let Some(live) = &self.live {
            live.project_name(&s.project).to_owned()
        } else {
            s.project.clone()
        };
        let mut sub_parts = Vec::with_capacity(3);
        if let Some(src) = source_badge.as_ref() {
            sub_parts.push(src.clone());
        }
        if !proj.is_empty() {
            sub_parts.push(proj);
        }
        sub_parts.push(format!(
            "{} {}",
            s.messages.len(),
            t.tr("messages", "条消息")
        ));

        let (lbl, bg, fg) = if s.running {
            (t.tr("Running", "运行中"), t.c("info-tint"), t.c("info"))
        } else if s.unread {
            (
                t.tr("New reply", "新回复"),
                t.c("bg-selected"),
                t.c("attention"),
            )
        } else {
            (
                t.tr("Completed", "已完成"),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            )
        };

        row()
            .id(("ov-pano-live-sess", s_idx))
            .justify_between()
            .px(px(16.0))
            .py(px(11.0))
            .gap(px(12.0))
            .cursor_pointer()
            .when(has_top_border, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .hover(|st| st.bg(t.c("bg-hover")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_overview_session_row(s_idx, window, cx);
            }))
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(10.0))
                    .child(icon(s.agent, 16.0, agent_mark_color(s.agent, t)))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(s.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(sub_parts.join(" · ")),
                            ),
                    ),
            )
            .child(pill_badge(lbl, bg, fg))
    }

    /// Compact live Bots section in Panorama with real status & 1-click routing.
    pub(super) fn render_panorama_bots_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.live_bots.bots.is_empty() {
            return None;
        }
        let t = self.theme;
        let bots = self.live_bots.sorted_bots();
        let total = bots.len();
        let mut card = col()
            .rounded(px(10.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        for (bi, bot) in bots.into_iter().take(8).enumerate() {
            let auth_count = bot.grant_asks.len() + bot.grant_holds.len();
            let target = if auth_count > 0 {
                OverviewOpenTarget::BotSettings {
                    bot_id: bot.id.clone(),
                }
            } else if bot.active_count > 0 || bot.needs_you_count > 0 {
                OverviewOpenTarget::BotWork {
                    bot_id: bot.id.clone(),
                    session_id: None,
                }
            } else {
                OverviewOpenTarget::BotChat {
                    bot_id: bot.id.clone(),
                    chat_id: bot.default_chat_id.clone(),
                }
            };
            let (dot_color, badge_bg, badge_fg) = if bot.paused || bot.status == "paused" {
                (t.c("text-tertiary"), t.c("bg-subtle"), t.c("text-tertiary"))
            } else if bot.needs_you_count > 0 || auth_count > 0 || bot.status == "needs_you" {
                (t.c("warning"), t.c("warning-tint"), t.c("warning"))
            } else if bot.active_count > 0 || bot.status == "running" {
                (t.c("info"), t.c("info-tint"), t.c("info"))
            } else {
                (t.c("success"), t.c("bg-subtle"), t.c("text-secondary"))
            };
            let sub: SharedString = if !bot.description.trim().is_empty() {
                format!("@{} · {}", bot.handle, bot.description.trim()).into()
            } else {
                format!("@{}", bot.handle).into()
            };

            card = card.child(
                row()
                    .id(("ov-pano-bot-row", bi))
                    .justify_between()
                    .px(px(16.0))
                    .py(px(10.0))
                    .gap(px(12.0))
                    .cursor_pointer()
                    .when(bi > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .hover(|st| st.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_overview_target(target.clone(), window, cx);
                    }))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(10.0))
                            .child(status_dot(dot_color, 7.0))
                            .child(
                                col()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(bot.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(sub),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(6.0))
                            .when(bot.active_count > 0, |el| {
                                el.child(pill_badge(
                                    if t.zh {
                                        format!("{} 进行中", bot.active_count)
                                    } else {
                                        format!("{} active", bot.active_count)
                                    },
                                    t.c("info-tint"),
                                    t.c("info"),
                                ))
                            })
                            .when(auth_count > 0, |el| {
                                el.child(pill_badge(
                                    if t.zh {
                                        format!("{auth_count} 项授权")
                                    } else {
                                        format!("{auth_count} auth")
                                    },
                                    t.c("warning-tint"),
                                    t.c("warning"),
                                ))
                            })
                            .child(pill_badge(
                                bot_status_label(&bot.status, bot.paused, t),
                                badge_bg,
                                badge_fg,
                            )),
                    ),
            );
        }

        Some(
            col()
                .gap(px(10.0))
                .child(
                    row()
                        .justify_between()
                        .items_baseline()
                        .gap(px(8.0))
                        .child(
                            row()
                                .items_baseline()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .line_height(px(18.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("fill-ink"))
                                        .child(t.tr("Bots", "Bots")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(total.to_string()),
                                ),
                        )
                        .child(
                            action_btn(
                                "ov-pano-open-bots",
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open Bots", "打开 Bots"),
                                false,
                                t,
                            )
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.navigate(Page::Bots, window, cx);
                                    this.ensure_live_bots_loaded(cx);
                                },
                            )),
                        ),
                )
                .child(card),
        )
    }
}
