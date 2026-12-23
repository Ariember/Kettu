//! Bot-scoped Routines inside Bot Settings (`Overview` tab): list rows with quick toggle and
//! direct Run/Stop, an inline creation view that inherits the Bot's agent/model/effort and
//! guardrails, and an inline detail/edit view with recent run history and upstream confirmations
//! (delete confirmation and kept-session trim confirmation only).
use gpui::{Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::input::{Input, Textarea};

use crate::{
    Workbench,
    bots_live::{
        BotRoutineConfirm, BotRoutineView, LiveBot, bot_routine_grant_level,
        bot_routine_permission_allowed, cap_bot_routine_permission_mode,
        workflow_permission_of_grant_level,
    },
    catalog::data::{PermLevel, ScheduleKind, weekday_short},
    pages::kit::{action_btn, chip_btn, pill_badge, status_dot, surface_card},
    routines_live::{
        EVERY_MINUTE_CHOICES, KEPT_SESSION_CHOICES, TIME_LIMIT_CHOICES, WireRoutine, WireRun,
        format_duration_ms, format_every_minutes, format_timestamp_short, safe_error_label,
    },
    settings::controls::switch_btn,
    ui::{Theme, col, icon, row},
};

const PERMISSION_MODES: [&str; 4] = ["ask", "accept-edits", "auto", "full-access"];

fn permission_mode_label(mode: &str, t: Theme) -> &'static str {
    match mode {
        "ask" => t.tr("Ask before actions", "执行前询问"),
        "accept-edits" => t.tr("Accept edits", "自动接受编辑"),
        "auto" => t.tr("Auto (commands)", "自动执行命令"),
        "full-access" => t.tr("Full access", "完全访问"),
        _ => t.tr("Follow scope", "跟随权限范围"),
    }
}

fn time_limit_label(minutes: u32, t: Theme) -> String {
    if minutes.is_multiple_of(60) {
        let hours = minutes / 60;
        if t.zh {
            format!("{hours} 小时")
        } else {
            format!("{hours}h")
        }
    } else if t.zh {
        format!("{minutes} 分钟")
    } else {
        format!("{minutes}m")
    }
}

fn routine_state_badge(routine: &WireRoutine, t: Theme) -> (&'static str, gpui::Hsla, gpui::Hsla) {
    if let Some(active) = &routine.active_run {
        match active.status.as_str() {
            "waiting" => (
                t.tr("Waiting", "等待审批"),
                t.c("warning-tint"),
                t.c("warning"),
            ),
            "queued" => (
                t.tr("Queued", "排队中"),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ),
            _ => (t.tr("Running", "运行中"), t.c("info-tint"), t.c("info")),
        }
    } else {
        match routine.state.as_str() {
            "paused" => (
                t.tr("Paused", "已暂停"),
                t.c("warning-tint"),
                t.c("warning"),
            ),
            "done" => (
                t.tr("Done", "已完成"),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ),
            "off" => (
                t.tr("Off", "已停用"),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ),
            _ => (t.tr("On", "已启用"), t.c("success-tint"), t.c("success")),
        }
    }
}

fn run_status_label(status: &str, t: Theme) -> &'static str {
    match status {
        "queued" => t.tr("Queued", "排队中"),
        "starting" => t.tr("Starting", "启动中"),
        "running" => t.tr("Running", "运行中"),
        "waiting" => t.tr("Waiting", "等待审批"),
        "succeeded" | "completed" => t.tr("Done", "已完成"),
        "failed" => t.tr("Failed", "失败"),
        "timed_out" => t.tr("Timed out", "超时"),
        "cancelled" => t.tr("Stopped", "已停止"),
        "interrupted" => t.tr("Interrupted", "已中断"),
        "skipped" => t.tr("Skipped", "已跳过"),
        _ => t.tr("Finished", "已结束"),
    }
}

fn run_status_color(status: &str, t: Theme) -> gpui::Hsla {
    match status {
        "succeeded" | "completed" => t.c("success"),
        "failed" | "timed_out" | "interrupted" => t.c("danger"),
        "waiting" | "queued" | "starting" | "running" => t.c("warning"),
        _ => t.c("text-tertiary"),
    }
}

fn contains_workspace_path(items: &[(String, String)], path: &str) -> bool {
    items.iter().any(|(existing, _)| {
        if cfg!(windows) {
            existing.eq_ignore_ascii_case(path)
        } else {
            existing == path
        }
    })
}

fn workspace_choices_for_bot(bot: &LiveBot, current_path: Option<&str>) -> Vec<(String, String)> {
    let mut items: Vec<(String, String)> = Vec::new();
    for grant in bot
        .project_grants
        .iter()
        .chain(bot.folder_grants.iter())
        .filter(|g| g.host_id.is_none())
    {
        if !contains_workspace_path(&items, &grant.path) {
            items.push((grant.path.clone(), grant.name.clone()));
        }
    }
    if let Some(cur) = current_path.filter(|p| !p.trim().is_empty())
        && !contains_workspace_path(&items, cur)
    {
        let fallback_name = cur
            .rsplit(['/', '\\'])
            .find(|seg| !seg.is_empty())
            .unwrap_or(cur)
            .to_owned();
        items.push((cur.to_owned(), fallback_name));
    }
    items
}

fn workspace_label_for_bot(bot: &LiveBot, project_path: Option<&str>, t: Theme) -> String {
    let Some(path) = project_path.filter(|p| !p.trim().is_empty()) else {
        return if t.zh {
            format!("{} 的工作区", bot.name)
        } else {
            format!("{}'s workspace", bot.name)
        };
    };
    if let Some(grant) = bot
        .project_grants
        .iter()
        .chain(bot.folder_grants.iter())
        .find(|g| {
            g.host_id.is_none()
                && if cfg!(windows) {
                    g.path.eq_ignore_ascii_case(path)
                } else {
                    g.path == path
                }
        })
    {
        return grant.name.clone();
    }
    path.rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn is_following_bot_agent(bot: &LiveBot, routine: &WireRoutine) -> bool {
    routine.inherit_bot_agent || (routine.options_count == 0 && routine.agent_id == bot.agent_id)
}

impl Workbench {
    pub(super) fn render_overview_routines_card(
        &self,
        bot: &LiveBot,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        if self.services_ready()
            && !self.live_routines.loaded
            && !self.live_routines.is_list_loading()
            && self.live_routines.load_error.is_none()
        {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    this.ensure_live_routines_loaded(cx);
                });
            });
        }

        match &self.live_bots.routine_view {
            BotRoutineView::List => self.render_bot_routines_list(bot, cx),
            BotRoutineView::New => self.render_bot_routine_form(bot, None, cx),
            BotRoutineView::Detail(rid) => {
                if let Some(routine) = self.live_routines.routine(rid).cloned()
                    && routine.bot_id.as_deref() == Some(bot.id.as_str())
                {
                    self.render_bot_routine_form(bot, Some(&routine), cx)
                } else {
                    self.render_bot_routine_missing(cx)
                }
            }
        }
    }

    fn render_bot_routines_list(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let routines: Vec<&WireRoutine> = self
            .live_routines
            .routines
            .iter()
            .filter(|r| r.bot_id.as_deref() == Some(bot.id.as_str()))
            .collect();
        let away = self.is_live_bot_home_offline();
        let mutating = self.live_routines.is_mutating();
        let bid_new = bot.id.clone();

        let mut card = surface_card(t).p(px(16.0)).gap(px(10.0)).child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("Clock01Icon", 14.5, t.c("text-primary")))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Routines", "定时任务")),
                        )
                        .when(!routines.is_empty(), |el| {
                            el.child(pill_badge(
                                routines.len().to_string(),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                        }),
                )
                .child(
                    row()
                        .gap(px(6.0))
                        .child(
                            action_btn(
                                "live-bot-routines-refresh",
                                Some("RefreshIcon"),
                                t.tr("Refresh", "刷新"),
                                false,
                                t,
                            )
                            .when(away || self.live_routines.is_list_loading(), |el| {
                                el.opacity(0.55)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_live_routines_list(cx);
                            })),
                        )
                        .child(
                            action_btn(
                                "live-bot-routines-new",
                                Some("Add01Icon"),
                                if t.zh {
                                    format!("给 {} 建定时任务", bot.name)
                                } else {
                                    format!("Assign to {}", bot.name)
                                },
                                false,
                                t,
                            )
                            .when(away || mutating, |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if !this.is_live_bot_home_offline() {
                                        this.open_live_bot_routine_new(bid_new.clone(), window, cx);
                                    }
                                },
                            )),
                        ),
                ),
        );

        if let Some(err) = self.live_routines.load_error.as_deref() {
            card = card.child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("danger"))
                            .child(safe_error_label(err, t)),
                    )
                    .child(
                        action_btn(
                            "live-bot-routines-retry",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_routines_list(cx);
                        })),
                    ),
            );
        }

        if let Some(err) = self.live_routines.action_error.as_deref() {
            card = card.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(safe_error_label(err, t)),
            );
        }

        if self.live_routines.is_list_loading() && !self.live_routines.loaded {
            return card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading routines…", "正在载入定时任务…")),
            );
        }

        if routines.is_empty() {
            return card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!(
                            "暂无绑定到「{}」的定时任务。新建后会默认继承它的智能体、模型、推理强度与防线限制。",
                            bot.name
                        )
                    } else {
                        format!(
                            "No routines assigned to {} yet. New routines inherit its agent, model, effort, and guardrails.",
                            bot.name
                        )
                    }),
            );
        }

        let mut list = col().gap(px(6.0));
        for (idx, routine) in routines.into_iter().enumerate() {
            let (st_label, st_bg, st_fg) = routine_state_badge(routine, t);
            let ws_name = workspace_label_for_bot(bot, routine.project_path.as_deref(), t);
            let subline = format!("{} · {ws_name}", routine.schedule.display(t));
            let rid_open = routine.id.clone();
            let rid_run = routine.id.clone();
            let rid_toggle = routine.id.clone();
            let next_enabled = !routine.enabled;
            let active_run_id = routine.active_run.as_ref().map(|r| r.id.clone());
            let name_disp = if routine.name.trim().is_empty() {
                t.tr("Untitled routine", "未命名定时任务").to_owned()
            } else {
                routine.name.clone()
            };

            let mut row_el = row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .when(!routine.enabled && active_run_id.is_none(), |el| {
                    el.opacity(0.75)
                })
                .child(
                    row()
                        .id(("live-bot-routine-open", idx))
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_live_bot_routine_detail(rid_open.clone(), window, cx);
                        }))
                        .child(icon("Clock01Icon", 14.0, t.c("text-secondary")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(name_disp),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(subline),
                                ),
                        ),
                );

            let mut right = row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(pill_badge(st_label, st_bg, st_fg));

            if let Some(run_id) = active_run_id {
                right = right.child(
                    action_btn(
                        ("live-bot-routine-stop", idx),
                        Some("Cancel01Icon"),
                        t.tr("Stop", "停止"),
                        false,
                        t,
                    )
                    .when(away || mutating, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cancel_live_routine_run(&rid_run, &run_id, cx);
                    })),
                );
            } else {
                right = right.child(
                    action_btn(
                        ("live-bot-routine-run", idx),
                        Some("PlayIcon"),
                        t.tr("Run now", "立即运行"),
                        false,
                        t,
                    )
                    .when(away || mutating, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_live_routine_now(&rid_run, cx);
                    })),
                );
            }

            right = right.child(switch_btn(
                t,
                ("live-bot-routine-toggle", idx),
                routine.enabled,
                away || mutating,
                cx,
                move |this, _, cx| {
                    this.toggle_live_routine(&rid_toggle, next_enabled, cx);
                },
            ));

            row_el = row_el.child(right);
            list = list.child(row_el);
        }

        card.child(list)
    }

    fn render_bot_routine_missing(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        surface_card(t)
            .p(px(16.0))
            .gap(px(10.0))
            .child(
                row().child(
                    action_btn(
                        "live-bot-routine-missing-back",
                        Some("ArrowLeft01Icon"),
                        t.tr("Back to routines", "返回定时任务列表"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_bot_routine_subpage(cx);
                    })),
                ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("This routine no longer exists.", "该定时任务已不存在。")),
            )
    }

    fn render_bot_routine_form(
        &self,
        bot: &LiveBot,
        existing: Option<&WireRoutine>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let draft = &self.live_bots.routine_draft;
        let away = self.is_live_bot_home_offline();
        let mutating = self.live_routines.is_mutating();
        let is_edit = existing.is_some();

        let agent_summary = {
            let mut parts = vec![self.live_bot_agent_label(&bot.agent_id)];
            if let Some(m) = bot.model.as_deref() {
                parts.push(m.to_owned());
            }
            if let Some(e) = bot.effort.as_deref() {
                parts.push(e.to_owned());
            }
            parts.join(" · ")
        };

        let mut header_actions = row().flex_wrap().gap(px(6.0));
        if let Some(routine) = existing {
            let rid_run = routine.id.clone();
            let rid_tog = routine.id.clone();
            let next_enabled = !routine.enabled;
            if let Some(active) = &routine.active_run {
                if let Some(sid) = active.session_id.clone().filter(|s| !s.is_empty()) {
                    let rid_seen = routine.id.clone();
                    header_actions = header_actions.child(
                        action_btn(
                            "live-bot-routine-view-active",
                            Some("ArrowRight01Icon"),
                            t.tr("View session", "查看会话"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_live_bot_routine_run_session(&rid_seen, &sid, window, cx);
                            },
                        )),
                    );
                }
                let run_id = active.id.clone();
                header_actions = header_actions.child(
                    action_btn(
                        "live-bot-routine-detail-stop",
                        Some("Cancel01Icon"),
                        t.tr("Stop", "停止"),
                        false,
                        t,
                    )
                    .when(away || mutating, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cancel_live_routine_run(&rid_run, &run_id, cx);
                    })),
                );
            } else {
                header_actions = header_actions.child(
                    action_btn(
                        "live-bot-routine-detail-run",
                        Some("PlayIcon"),
                        t.tr("Run now", "立即运行"),
                        false,
                        t,
                    )
                    .when(away || mutating, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_live_routine_now(&rid_run, cx);
                    })),
                );
            }
            header_actions = header_actions.child(switch_btn(
                t,
                "live-bot-routine-detail-toggle",
                routine.enabled,
                away || mutating,
                cx,
                move |this, _, cx| {
                    this.toggle_live_routine(&rid_tog, next_enabled, cx);
                },
            ));
        }

        let mut card = surface_card(t).p(px(16.0)).gap(px(12.0)).child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            action_btn(
                                "live-bot-routine-back",
                                Some("ArrowLeft01Icon"),
                                t.tr("Routines", "定时任务"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_live_bot_routine_subpage(cx);
                            })),
                        )
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(if is_edit {
                                    t.tr("Edit Bot routine", "编辑 Bot 定时任务")
                                } else {
                                    t.tr("New Bot routine", "新建 Bot 定时任务")
                                }),
                        ),
                )
                .child(header_actions),
        );

        // Waiting / Paused / Error notices
        if let Some(routine) = existing {
            if let Some(active) = &routine.active_run
                && active.status == "waiting"
            {
                let open_sid = active.session_id.clone().filter(|s| !s.is_empty());
                let rid_seen = routine.id.clone();
                card = card.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("warning"))
                        .bg(t.c("warning-tint"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(t.tr(
                                    "Current run is waiting for your approval.",
                                    "当前运行正在等待你审批权限。",
                                )),
                        )
                        .when_some(open_sid, |el, sid| {
                            el.child(
                                action_btn(
                                    "live-bot-routine-open-waiting",
                                    Some("ArrowRight01Icon"),
                                    t.tr("Open run", "打开会话"),
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_live_bot_routine_run_session(
                                            &rid_seen, &sid, window, cx,
                                        );
                                    },
                                )),
                            )
                        }),
                );
            }
            if routine.state == "paused" && routine.pause.is_some() {
                card = card.child(
                    row()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("warning"))
                        .bg(t.c("warning-tint"))
                        .child(icon("PauseIcon", 14.0, t.c("warning")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(t.tr(
                                    "Paused due to agent usage plan limit.",
                                    "因智能体额度限制已自动暂停。",
                                )),
                        ),
                );
            }
        }

        if let Some(err) = self.live_bots.routine_validation_error {
            card = card.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(err.label(t)),
            );
        } else if let Some(err) = self
            .live_bots
            .routine_error
            .as_deref()
            .or(self.live_routines.action_error.as_deref())
        {
            card = card.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(safe_error_label(err, t)),
            );
        }

        // Bot inheritance & guardrails banner
        let mut guardrails = row().flex_wrap().gap(px(5.0));
        if let Some(daily) = bot.limits.max_daily {
            guardrails = guardrails.child(pill_badge(
                if t.zh {
                    format!("每日上限 {daily}")
                } else {
                    format!("Max {daily}/day")
                },
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
        if let Some(conc) = bot.limits.max_concurrent {
            guardrails = guardrails.child(pill_badge(
                if t.zh {
                    format!("并发上限 {conc}")
                } else {
                    format!("Max {conc} concurrent")
                },
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
        if let Some(tl) = bot.limits.time_limit_minutes {
            guardrails = guardrails.child(pill_badge(
                if t.zh {
                    format!("单次限时 {}", time_limit_label(tl as u32, t))
                } else {
                    format!("Limit {}", time_limit_label(tl as u32, t))
                },
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
        let inherit_banner = row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("SparklesIcon", 14.0, t.c("info")))
                    .child(
                        col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(if t.zh {
                                        format!("继承 {} 的智能体与防线配置", bot.name)
                                    } else {
                                        format!("Inherits {}'s agent & guardrails", bot.name)
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(agent_summary),
                            )
                            .child(guardrails),
                    ),
            )
            .when_some(
                existing.filter(|r| !is_following_bot_agent(bot, r)),
                |el, _| {
                    let bot_ag = bot.agent_id.clone();
                    el.child(
                        action_btn(
                            "live-bot-routine-follow-bot",
                            Some("SparklesIcon"),
                            if t.zh {
                                format!("恢复跟随 {}", bot.name)
                            } else {
                                format!("Follow {}", bot.name)
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.routine_draft.agent_id = bot_ag.clone();
                            this.live_bots.routine_draft.inherit_bot_agent = true;
                            cx.notify();
                        })),
                    )
                },
            );
        card = card.child(inherit_banner);

        // Name & Prompt inputs
        let mut fields = col().gap(px(8.0));
        if let Some(name_ent) = &self.live_bots.routine_name_input {
            fields = fields.child(
                col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Name (optional)", "任务名称（可选）")),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(name_ent)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    ),
            );
        }
        if let Some(prompt_ent) = &self.live_bots.routine_prompt_input {
            fields = fields.child(
                col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Prompt", "执行指令")),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Textarea::new(prompt_ent)
                                    .appearance(false)
                                    .bordered(false)
                                    .min_h(px(84.0))
                                    .w_full()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    ),
            );
        }
        card = card.child(fields);

        // Schedule section
        let mut kind_row = row().flex_wrap().gap(px(5.0));
        for (ki, kind) in ScheduleKind::ALL.into_iter().enumerate() {
            let active = draft.schedule_kind == kind;
            kind_row = kind_row.child(
                chip_btn(("live-bot-rt-kind", ki), kind.label(t), active, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_bots.routine_draft.schedule_kind = kind;
                        if kind == ScheduleKind::Weekly
                            && this.live_bots.routine_draft.days.is_empty()
                        {
                            this.live_bots.routine_draft.days = vec![1, 2, 3, 4, 5];
                        }
                        cx.notify();
                    },
                )),
            );
        }

        let mut sched_box = col()
            .gap(px(8.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Schedule", "触发计划")),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(draft.preview_schedule_text(t)),
                    ),
            )
            .child(kind_row);

        match draft.schedule_kind {
            ScheduleKind::Weekly => {
                let mut days_row = row().flex_wrap().gap(px(4.0));
                for day in [1u8, 2, 3, 4, 5, 6, 0] {
                    let on = draft.days.contains(&day);
                    days_row = days_row.child(
                        chip_btn(
                            ("live-bot-rt-day", day as usize),
                            weekday_short(day, t),
                            on,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let days = &mut this.live_bots.routine_draft.days;
                            if let Some(pos) = days.iter().position(|&d| d == day) {
                                days.remove(pos);
                            } else {
                                days.push(day);
                            }
                            cx.notify();
                        })),
                    );
                }
                sched_box = sched_box.child(days_row);
            }
            ScheduleKind::Every => {
                let mut every_row = row().flex_wrap().gap(px(4.0));
                for (ei, mins) in EVERY_MINUTE_CHOICES.into_iter().enumerate() {
                    let active = draft.every_minutes == mins;
                    every_row = every_row.child(
                        chip_btn(
                            ("live-bot-rt-every", ei),
                            format_every_minutes(mins, t),
                            active,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.routine_draft.every_minutes = mins;
                            cx.notify();
                        })),
                    );
                }
                sched_box = sched_box.child(every_row);
            }
            ScheduleKind::Once => {
                if let Some(date_ent) = &self.live_bots.routine_date_input {
                    sched_box = sched_box.child(
                        row()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Date (YYYY-MM-DD)", "日期 (YYYY-MM-DD)")),
                            )
                            .child(
                                div()
                                    .w(px(140.0))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-surface"))
                                    .child(
                                        Input::new(date_ent)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-primary"))
                                            .px_0()
                                            .py_0(),
                                    ),
                            ),
                    );
                }
            }
            ScheduleKind::Cron => {
                if let Some(cron_ent) = &self.live_bots.routine_cron_input {
                    sched_box = sched_box.child(
                        div()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-surface"))
                            .child(
                                Input::new(cron_ent)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    );
                }
            }
            ScheduleKind::Daily => {}
        }

        if draft.schedule_kind != ScheduleKind::Cron
            && let Some(time_ent) = &self.live_bots.routine_time_input
        {
            sched_box = sched_box.child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Time (HH:mm)", "时间 (HH:mm)")),
                    )
                    .child(
                        div()
                            .w(px(96.0))
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-surface"))
                            .child(
                                Input::new(time_ent)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            ),
                    ),
            );
        }
        card = card.child(sched_box);

        // Workspace selector (Bot's own workspace + authorized local projects & folders)
        let workspaces = workspace_choices_for_bot(bot, draft.project_path.as_deref());
        let grant_level = bot_routine_grant_level(bot, draft.project_path.as_deref());
        let mut ws_row = row().flex_wrap().gap(px(5.0)).child(
            chip_btn(
                "live-bot-rt-ws-own",
                if t.zh {
                    format!("{} 的工作区", bot.name)
                } else {
                    format!("{}'s workspace", bot.name)
                },
                draft.project_path.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.routine_draft.project_path = None;
                cx.notify();
            })),
        );
        for (wi, (wpath, wname)) in workspaces.into_iter().enumerate() {
            let active = draft.project_path.as_deref() == Some(wpath.as_str());
            let bot_snap = bot.clone();
            ws_row = ws_row.child(chip_btn(("live-bot-rt-ws", wi), wname, active, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.live_bots.routine_draft.project_path = Some(wpath.clone());
                    if let Some(cur_pm) = this.live_bots.routine_draft.permission_mode.as_deref() {
                        let next_grant = bot_routine_grant_level(&bot_snap, Some(&wpath));
                        this.live_bots.routine_draft.permission_mode =
                            cap_bot_routine_permission_mode(Some(cur_pm), next_grant)
                                .map(str::to_owned);
                    }
                    cx.notify();
                }),
            ));
        }

        // Scope level & Web access
        let mut scope_row = row().flex_wrap().gap(px(5.0));
        for (si, lvl) in PermLevel::ALL.into_iter().enumerate() {
            let active = draft.perm_level == lvl;
            scope_row = scope_row.child(
                chip_btn(("live-bot-rt-scope", si), lvl.title(t), active, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_bots.routine_draft.perm_level = lvl;
                        cx.notify();
                    },
                )),
            );
        }

        // Permission mode capped by Bot grant level (matching BotRoutinePermissionModeRow)
        let effective_pm =
            cap_bot_routine_permission_mode(draft.permission_mode.as_deref(), grant_level);
        let pm_capped =
            draft.permission_mode.is_some() && effective_pm != draft.permission_mode.as_deref();
        let mut pm_row = row().flex_wrap().gap(px(5.0)).child(
            chip_btn(
                "live-bot-rt-pm-follow",
                t.tr("Follow scope", "跟随权限范围"),
                draft.permission_mode.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.routine_draft.permission_mode = None;
                cx.notify();
            })),
        );
        for (pi, mode) in PERMISSION_MODES.into_iter().enumerate() {
            let allowed = bot_routine_permission_allowed(mode, grant_level);
            let active = draft.permission_mode.as_deref() == Some(mode);
            pm_row = pm_row.child(
                chip_btn(
                    ("live-bot-rt-pm", pi),
                    permission_mode_label(mode, t),
                    active,
                    t,
                )
                .when(active && mode == "full-access", |el| {
                    el.border_color(t.c("warning")).text_color(t.c("warning"))
                })
                .when(!allowed, |el| el.opacity(0.45))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if allowed {
                        this.live_bots.routine_draft.permission_mode = Some(mode.to_owned());
                        cx.notify();
                    }
                })),
            );
        }

        // Time limit & Kept run sessions
        let mut tl_row = row().flex_wrap().gap(px(5.0));
        for (ti, mins) in TIME_LIMIT_CHOICES.into_iter().enumerate() {
            let active = draft.time_limit_minutes == mins;
            tl_row = tl_row.child(
                chip_btn(("live-bot-rt-tl", ti), time_limit_label(mins, t), active, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.live_bots.routine_draft.time_limit_minutes = mins;
                        cx.notify();
                    }),
                ),
            );
        }
        let tl_capped = bot
            .limits
            .time_limit_minutes
            .is_some_and(|cap| u64::from(draft.time_limit_minutes) > cap);

        let mut kept_row = row().flex_wrap().gap(px(5.0));
        for (ki, count) in KEPT_SESSION_CHOICES.into_iter().enumerate() {
            let active = draft.kept_run_sessions == count;
            kept_row = kept_row.child(
                chip_btn(("live-bot-rt-kept", ki), count.to_string(), active, t).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.live_bots.routine_draft.kept_run_sessions = count;
                        cx.notify();
                    }),
                ),
            );
        }

        let max_pm_hint: SharedString = match grant_level {
            Some(lvl) => {
                let max_lbl = permission_mode_label(workflow_permission_of_grant_level(lvl), t);
                if t.zh {
                    format!("受此工作区授权限制，最高可用「{max_lbl}」。").into()
                } else {
                    format!("Capped by this workspace's grant (up to {max_lbl}).").into()
                }
            }
            None => t
                .tr(
                    "This Bot has no grant on the selected workspace.",
                    "此 Bot 对当前所选工作区暂无授权。",
                )
                .into(),
        };

        let options_box = col()
            .gap(px(10.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Workspace", "运行工作区")),
                    )
                    .child(ws_row),
            )
            .child(
                col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Permission scope", "权限范围")),
                    )
                    .child(scope_row),
            )
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Web access", "允许联网")),
                    )
                    .child(switch_btn(
                        t,
                        "live-bot-rt-web",
                        draft.web_access,
                        away || mutating,
                        cx,
                        |this, _, cx| {
                            this.live_bots.routine_draft.web_access =
                                !this.live_bots.routine_draft.web_access;
                            cx.notify();
                        },
                    )),
            )
            .child(
                col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Permission mode", "权限模式")),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(max_pm_hint),
                    )
                    .child(pm_row)
                    .when(pm_capped, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Configured mode exceeds this Bot's grant and will be capped at runtime.",
                                    "当前配置的权限模式超出此 Bot 的工作区授权，运行时将按授权上限降级。",
                                )),
                        )
                    })
                    .when(effective_pm == Some("full-access"), |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Full access runs without prompting for approval.",
                                    "完全访问模式将在无人值守时跳过操作确认。",
                                )),
                        )
                    }),
            )
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Allow child sessions", "允许派生子会话")),
                    )
                    .child(switch_btn(
                        t,
                        "live-bot-rt-subsessions",
                        draft.allow_subsessions,
                        away || mutating,
                        cx,
                        |this, _, cx| {
                            this.live_bots.routine_draft.allow_subsessions =
                                !this.live_bots.routine_draft.allow_subsessions;
                            cx.notify();
                        },
                    )),
            )
            .child(
                col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Time limit", "单次运行限时")),
                    )
                    .child(tl_row)
                    .when(tl_capped, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Exceeds this Bot's time limit guardrail; the Bot's limit applies.",
                                    "超出此 Bot 的单次限时防线，实际执行会按 Bot 上限截断。",
                                )),
                        )
                    }),
            )
            .child(
                col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Kept run sessions", "保留最近运行会话数")),
                    )
                    .child(kept_row),
            );
        card = card.child(options_box);

        // TrimKept confirmation (upstream `routine-entries.tsx:1318`)
        if let Some(BotRoutineConfirm::TrimKept {
            routine_id,
            kept,
            removing,
        }) = &self.live_bots.routine_confirm
        {
            let rid_trim = routine_id.clone();
            let title: SharedString = if t.zh {
                format!("将保留上限调低至 {kept} 会立即清理 {removing} 个更早的运行会话？").into()
            } else {
                format!("Lowering kept runs to {kept} will remove {removing} older run session(s)?")
                    .into()
            };
            card = card.child(
                col()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("danger"))
                            .child(title),
                    )
                    .child(
                        row()
                            .justify_end()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-rt-trim-cancel",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.routine_confirm = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-rt-trim-confirm",
                                    Some("Tick02Icon"),
                                    t.tr("Save & trim", "确认保存并清理"),
                                    true,
                                    t,
                                )
                                .bg(t.c("danger"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.submit_live_bot_routine_update(&rid_trim, true, cx);
                                    },
                                )),
                            ),
                    ),
            );
        }

        // Primary form actions (Create / Save)
        let can_submit = !away && !mutating && !draft.prompt.trim().is_empty();
        if let Some(routine) = existing {
            let rid_save = routine.id.clone();
            let dirty = draft.is_dirty(routine);
            card = card.child(
                row().justify_end().gap(px(8.0)).child(
                    action_btn(
                        "live-bot-rt-save",
                        Some("Tick02Icon"),
                        if mutating {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Save changes", "保存修改")
                        },
                        dirty && can_submit,
                        t,
                    )
                    .when(!dirty || !can_submit, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if dirty && !this.is_live_bot_home_offline() {
                            this.submit_live_bot_routine_update(&rid_save, false, cx);
                        }
                    })),
                ),
            );

            // Recent run history
            card = card.child(self.render_bot_routine_runs(routine, cx));

            // Danger zone: Delete routine (with upstream DeleteRoutineDialog confirmation)
            if let Some(BotRoutineConfirm::Delete {
                routine_id,
                name,
                sessions,
            }) = &self.live_bots.routine_confirm
                && routine_id == &routine.id
            {
                let rid_del = routine_id.clone();
                let del_msg: SharedString = if t.zh {
                    format!(
                        "确定删除定时任务「{name}」？它已关联 {sessions} 个运行会话，删除后不再定时触发。"
                    )
                    .into()
                } else {
                    format!(
                        "Delete routine \"{name}\"? It has {sessions} run session(s) and will stop running on schedule."
                    )
                    .into()
                };
                card = card.child(
                    col()
                        .p(px(12.0))
                        .gap(px(8.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(t.c("danger-border"))
                        .bg(t.c("danger-tint"))
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("danger"))
                                .child(del_msg),
                        )
                        .child(
                            row()
                                .justify_end()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        "live-bot-rt-del-cancel",
                                        None,
                                        t.tr("Cancel", "取消"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.routine_confirm = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "live-bot-rt-del-confirm",
                                        Some("Delete02Icon"),
                                        t.tr("Delete routine", "确认删除"),
                                        true,
                                        t,
                                    )
                                    .bg(t.c("danger"))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.confirm_live_bot_routine_delete(&rid_del, cx);
                                        },
                                    )),
                                ),
                        ),
                );
            } else {
                let rid_ask = routine.id.clone();
                let rname = routine.name.clone();
                let rsess = routine.sessions;
                card = card.child(
                    row()
                        .justify_between()
                        .pt(px(8.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Remove this scheduled routine from this Bot.",
                                    "移除此 Bot 下的该定时任务。",
                                )),
                        )
                        .child(
                            action_btn(
                                "live-bot-rt-delete",
                                Some("Delete02Icon"),
                                t.tr("Delete routine…", "删除定时任务…"),
                                false,
                                t,
                            )
                            .text_color(t.c("danger"))
                            .border_color(t.c("danger-border"))
                            .when(away || mutating, |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.live_bots.routine_confirm =
                                        Some(BotRoutineConfirm::Delete {
                                            routine_id: rid_ask.clone(),
                                            name: rname.clone(),
                                            sessions: rsess,
                                        });
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
        } else {
            let bid_create = bot.id.clone();
            card = card.child(
                row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "live-bot-rt-create-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_live_bot_routine_subpage(cx);
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-rt-create-submit",
                            Some("Tick02Icon"),
                            if mutating {
                                t.tr("Creating…", "创建中…")
                            } else {
                                t.tr("Create routine", "创建定时任务")
                            },
                            can_submit,
                            t,
                        )
                        .when(!can_submit, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.is_live_bot_home_offline() {
                                this.submit_live_bot_routine_create(bid_create.clone(), cx);
                            }
                        })),
                    ),
            );
        }

        card
    }

    fn render_bot_routine_runs(&self, routine: &WireRoutine, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let cache = self.live_routines.runs_by_id.get(&routine.id);
        let mut box_el = col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Recent runs", "最近运行记录")),
                            )
                            .when(routine.runs > 0, |el| {
                                el.child(pill_badge(
                                    routine.runs.to_string(),
                                    t.c("bg-subtle"),
                                    t.c("text-secondary"),
                                ))
                            }),
                    )
                    .child({
                        let rid = routine.id.clone();
                        action_btn(
                            "live-bot-rt-runs-refresh",
                            Some("RefreshIcon"),
                            t.tr("Refresh", "刷新"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_routine_runs(&rid, None, cx);
                        }))
                    }),
            );

        let Some(cache) = cache else {
            return box_el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading run history…", "正在载入运行历史…")),
            );
        };

        if let Some(err) = cache.error.as_deref() {
            return box_el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(safe_error_label(err, t)),
            );
        }

        if cache.runs.is_empty() {
            return box_el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No runs yet.", "暂无运行记录。")),
            );
        }

        for (ri, run) in cache.runs.iter().enumerate() {
            box_el = box_el.child(self.render_bot_routine_run_row(routine, run, ri, cx));
        }

        if let Some(older) = cache.older {
            let rid = routine.id.clone();
            box_el = box_el.child(
                row().justify_end().child(
                    action_btn(
                        "live-bot-rt-runs-more",
                        Some("ArrowDown01Icon"),
                        if cache.loading {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Show more", "加载更早")
                        },
                        false,
                        t,
                    )
                    .when(cache.loading, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_routine_runs(&rid, Some(older), cx);
                    })),
                ),
            );
        }

        box_el
    }

    fn render_bot_routine_run_row(
        &self,
        routine: &WireRoutine,
        run: &WireRun,
        idx: usize,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let dot_col = run_status_color(&run.status, t);
        let summary = run
            .summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| run_status_label(&run.status, t).to_owned());
        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(ts) = run.started_at.or(run.scheduled_for) {
            meta_parts.push(format_timestamp_short(ts, t));
        }
        meta_parts.push(if run.trigger == "manual" {
            t.tr("Manual", "手动").to_owned()
        } else {
            t.tr("Scheduled", "定时").to_owned()
        });
        if run.working_ms > 0 {
            meta_parts.push(format_duration_ms(run.working_ms, t));
        }
        let meta = meta_parts.join(" · ");
        let run_sid = run.session_id.clone().filter(|s| !s.is_empty());
        let failed_expandable = run.is_failed_without_session();
        let expanded =
            self.live_bots.routine_expanded_failed_run_id.as_deref() == Some(run.id.as_str());
        let rid = routine.id.clone();
        let run_id = run.id.clone();

        let mut wrap = col()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(status_dot(dot_col, 7.0))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-primary"))
                                            .child(summary),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(meta),
                                    ),
                            ),
                    )
                    .when_some(run_sid.clone(), |el, sid| {
                        el.child(
                            action_btn(
                                ("live-bot-rt-run-open", idx),
                                Some("ArrowRight01Icon"),
                                t.tr("Open", "打开"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_bot_routine_run_session(&rid, &sid, window, cx);
                                },
                            )),
                        )
                    })
                    .when(run_sid.is_none() && failed_expandable, |el| {
                        el.child(
                            action_btn(
                                ("live-bot-rt-run-details", idx),
                                Some("ArrowDown01Icon"),
                                if expanded {
                                    t.tr("Hide", "收起")
                                } else {
                                    t.tr("Details", "详情")
                                },
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.live_bots.routine_expanded_failed_run_id.as_deref()
                                        == Some(run_id.as_str())
                                    {
                                        this.live_bots.routine_expanded_failed_run_id = None;
                                    } else {
                                        this.live_bots.routine_expanded_failed_run_id =
                                            Some(run_id.clone());
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            );

        if expanded && failed_expandable {
            let reason = run
                .reason
                .as_deref()
                .or(run.stop_reason.as_deref())
                .unwrap_or("failed");
            wrap = wrap.child(
                div()
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .bg(t.c("danger-tint"))
                    .whitespace_normal()
                    .text_size(px(11.0))
                    .text_color(t.c("danger"))
                    .child(if t.zh {
                        format!("未能创建运行会话（状态：{}，原因：{reason}）。", run.status)
                    } else {
                        format!(
                            "Run ended without a session (status: {}, reason: {reason}).",
                            run.status
                        )
                    }),
            );
        }

        wrap
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspace_choices_dedupes_grants_and_keeps_current_fallback() {
        let bot: LiveBot = serde_json::from_value(json!({
            "id": "b1",
            "name": "Dev",
            "handle": "dev",
            "agentId": "codex",
            "projectGrants": [
                { "hostId": null, "hostName": "", "path": "/repo/app", "name": "app", "level": "write" },
                { "hostId": "remote-1", "hostName": "Mac", "path": "/repo/remote", "name": "remote", "level": "read" }
            ],
            "folderGrants": [
                { "hostId": null, "hostName": "", "path": "/repo/app", "name": "dup", "level": "read" },
                { "hostId": null, "hostName": "", "path": "/data/logs", "name": "logs", "level": "read" }
            ]
        }))
        .unwrap();
        let choices = workspace_choices_for_bot(&bot, Some("/custom/legacy"));
        assert_eq!(
            choices,
            vec![
                ("/repo/app".to_owned(), "app".to_owned()),
                ("/data/logs".to_owned(), "logs".to_owned()),
                ("/custom/legacy".to_owned(), "legacy".to_owned()),
            ]
        );
    }
}
