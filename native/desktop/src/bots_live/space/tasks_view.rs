//! Delivery cards, retry, queue/host moves, archive/cleanup/delete record, copy/detach,
//! and Bot handoff UI.

use gpui::{Context, Div, FontWeight, MouseButton, div, prelude::*, px};
use gpui_component::input::Input;

use super::model::{
    DeliveryInfo, RichBotRequest, TaskSubFilter, delivery_outcome_label, delivery_step_label,
};
use crate::{
    Workbench,
    bots_live::{request_error_kind_label, request_source_label, request_status_label},
    pages::kit::{action_btn, chip_btn, empty_card, kettu_checkbox, pill_badge},
    settings::controls::{danger_btn, ghost_btn_small, primary_btn_small, secondary_btn_small},
    ui::{col, icon, row},
};

impl Workbench {
    /// Reusable delivery card for a request (used by `pages/bots/live/work.rs` so the
    /// Work tab can show Merge / Push & PR / Discard / Hold / Continue inline without
    /// duplicating delivery UI or service calls).
    #[allow(dead_code)]
    pub(crate) fn render_bot_space_delivery_card(
        &self,
        bot_id: &str,
        request_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let tasks = self.live_bots.space.tasks.as_ref()?;
        if tasks.bot_id != bot_id {
            return None;
        }
        let (idx, req) = tasks
            .requests
            .iter()
            .enumerate()
            .find(|(_, r)| r.id == request_id)?;
        let delivery = req.delivery.as_ref()?;
        Some(self.render_delivery_block(bot_id, request_id, delivery, 10_000 + idx, cx))
    }

    /// Reusable Space-exclusive request actions (`Move to <host>`, `Detach to project`,
    /// `Stop & clean up` / `Clean up`) for `pages/bots/live/work.rs`, intentionally
    /// omitting actions (`Copy`, `Archive`, `Delete`) that the Work tab already renders.
    #[allow(dead_code)]
    pub(crate) fn render_bot_space_request_extra_actions(
        &self,
        bot_id: &str,
        request_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let tasks = self.live_bots.space.tasks.as_ref()?;
        if tasks.bot_id != bot_id {
            return None;
        }
        let (idx, req) = tasks
            .requests
            .iter()
            .enumerate()
            .find(|(_, r)| r.id == request_id)?;
        let t = self.theme;
        let salt = 20_000 + idx;
        let mut acts = row().flex_wrap().gap(px(6.0));
        let mut has_any = false;

        if req.can_move_host {
            let targets: Vec<_> = self
                .live_bots
                .space
                .effective_targets()
                .iter()
                .filter(|target| target.online && target.host_id != req.target_host_id)
                .cloned()
                .collect();
            for (ti, target) in targets.into_iter().enumerate() {
                let bot = bot_id.to_owned();
                let rid = req.id.clone();
                let target_host_id = target.host_id.clone();
                let lbl = if t.zh {
                    format!("换到 {}", target.name)
                } else {
                    format!("Move to {}", target.name)
                };
                acts = acts.child(secondary_btn_small(
                    t,
                    ("bot-work-extra-move-host", salt * 16 + ti),
                    &lbl,
                    None,
                    cx,
                    move |this, _, cx| {
                        this.send_move_request(&bot, rid.clone(), target_host_id.clone(), cx);
                    },
                ));
                has_any = true;
            }
        }
        if req.session_id.is_some() && !req.archived {
            let bot_detach = bot_id.to_owned();
            let rid_detach = req.id.clone();
            acts = acts.child(ghost_btn_small(
                t,
                ("bot-work-extra-detach", salt),
                t.tr("Detach to project", "移到项目列表"),
                cx,
                move |this, _, cx| {
                    this.send_detach_session(&bot_detach, rid_detach.clone(), cx);
                },
            ));
            has_any = true;
        }
        if !req.archived && (req.is_active() || req.is_not_done() || req.needs_delivery_choice()) {
            let bot = bot_id.to_owned();
            let req_clone = req.clone();
            acts = acts.child(ghost_btn_small(
                t,
                ("bot-work-extra-cleanup", salt),
                if req.needs_cleanup_confirm {
                    t.tr("Stop & clean up", "停止并清理")
                } else {
                    t.tr("Clean up", "清理")
                },
                cx,
                move |this, window, cx| {
                    this.cleanup_space_request(bot.clone(), &req_clone, window, cx);
                },
            ));
            has_any = true;
        }

        has_any.then_some(acts)
    }

    pub(super) fn render_space_tasks_section(&self, bot_id: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(snap) = self.live_bots.space.tasks.as_ref() else {
            return div()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Loading tasks and deliveries…", "正在读取任务与交付记录…"));
        };

        let filter = self.live_bots.space.task_filter;
        let active_count = snap
            .requests
            .iter()
            .filter(|r| !r.archived && (r.is_active() || r.needs_delivery_choice()))
            .count();
        let done_count = snap
            .requests
            .iter()
            .filter(|r| !r.archived && r.status == "delivered" && !r.needs_delivery_choice())
            .count();
        let not_done_count = snap
            .requests
            .iter()
            .filter(|r| !r.archived && r.is_not_done())
            .count();
        let archived_count = snap.requests.iter().filter(|r| r.archived).count();
        let handoff_count = snap.handoffs.len();

        let bot_arch_done = bot_id.to_owned();
        let filter_bar = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        chip_btn(
                            "bot-space-tf-active",
                            if t.zh {
                                format!("待处理与进行中 ({active_count})")
                            } else {
                                format!("Needs you & Active ({active_count})")
                            },
                            filter == TaskSubFilter::ActiveAndNeeds,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.task_filter = TaskSubFilter::ActiveAndNeeds;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "bot-space-tf-done",
                            if t.zh {
                                format!("已完成 ({done_count})")
                            } else {
                                format!("Completed ({done_count})")
                            },
                            filter == TaskSubFilter::Completed,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.task_filter = TaskSubFilter::Completed;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "bot-space-tf-notdone",
                            if t.zh {
                                format!("未完成 ({not_done_count})")
                            } else {
                                format!("Not done ({not_done_count})")
                            },
                            filter == TaskSubFilter::NotDone,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.task_filter = TaskSubFilter::NotDone;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "bot-space-tf-archived",
                            if t.zh {
                                format!("已归档 ({archived_count})")
                            } else {
                                format!("Archived ({archived_count})")
                            },
                            filter == TaskSubFilter::Archived,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.task_filter = TaskSubFilter::Archived;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "bot-space-tf-handoff",
                            if t.zh {
                                format!("交接 Handoff ({handoff_count})")
                            } else {
                                format!("Handoffs ({handoff_count})")
                            },
                            filter == TaskSubFilter::Handoffs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.task_filter = TaskSubFilter::Handoffs;
                            cx.notify();
                        })),
                    ),
            )
            .when(
                done_count + not_done_count > 0 && filter != TaskSubFilter::Handoffs,
                |el| {
                    el.child(secondary_btn_small(
                        t,
                        "bot-space-archive-all-done",
                        t.tr("Archive finished", "归档已结束"),
                        Some("Archive01Icon"),
                        cx,
                        move |this, _, cx| {
                            this.send_archive_done(&bot_arch_done, cx);
                        },
                    ))
                },
            );

        if filter == TaskSubFilter::Handoffs {
            return col()
                .w_full()
                .gap(px(10.0))
                .child(filter_bar)
                .child(self.render_space_handoffs(bot_id, cx));
        }

        let items: Vec<&RichBotRequest> = snap
            .requests
            .iter()
            .filter(|r| match filter {
                TaskSubFilter::ActiveAndNeeds => {
                    !r.archived && (r.is_active() || r.needs_delivery_choice())
                }
                TaskSubFilter::Completed => {
                    !r.archived && r.status == "delivered" && !r.needs_delivery_choice()
                }
                TaskSubFilter::NotDone => !r.archived && r.is_not_done(),
                TaskSubFilter::Archived => r.archived,
                TaskSubFilter::Handoffs => false,
            })
            .collect();

        let mut wrap = col().w_full().gap(px(10.0)).child(filter_bar);

        if filter == TaskSubFilter::Archived {
            wrap = wrap.child(self.render_archived_bulk_bar(bot_id, &items, cx));
        }

        if items.is_empty() {
            return wrap.child(empty_card(
                "Clock01Icon",
                t.tr("No tasks in this view", "当前分类暂无任务"),
                t.tr(
                    "Delivery decisions, retries, queue moves, and archived records appear here.",
                    "待确认交付、重试、排队调整与归档工作记录会显示在这里。",
                ),
                t,
            ));
        }

        for (idx, req) in items.into_iter().enumerate() {
            wrap = wrap.child(self.render_rich_task_card(bot_id, req, idx, filter, cx));
        }
        wrap
    }

    fn render_archived_bulk_bar(
        &self,
        bot_id: &str,
        items: &[&RichBotRequest],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let deletable_ids: Vec<String> = items
            .iter()
            .filter(|r| r.can_delete)
            .map(|r| r.id.clone())
            .collect();
        let selected: Vec<String> = deletable_ids
            .iter()
            .filter(|id| self.live_bots.space.selected_archived.contains(id.as_str()))
            .cloned()
            .collect();
        let bot_del = bot_id.to_owned();
        let bot_restore = bot_id.to_owned();
        let restore_ids = selected.clone();

        row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!(
                            "已选 {} / {} 条可删除记录",
                            selected.len(),
                            deletable_ids.len()
                        )
                    } else {
                        format!(
                            "{} of {} deletable selected",
                            selected.len(),
                            deletable_ids.len()
                        )
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .when(!deletable_ids.is_empty(), |el| {
                        let all_ids = deletable_ids.clone();
                        let all_selected = selected.len() == deletable_ids.len();
                        el.child(secondary_btn_small(
                            t,
                            "bot-space-arch-select-all",
                            if all_selected {
                                t.tr("Clear selection", "取消全选")
                            } else {
                                t.tr("Select all", "全选已结束")
                            },
                            None,
                            cx,
                            move |this, _, cx| {
                                if all_selected {
                                    this.live_bots.space.selected_archived.clear();
                                } else {
                                    for id in &all_ids {
                                        this.live_bots.space.selected_archived.insert(id.clone());
                                    }
                                }
                                cx.notify();
                            },
                        ))
                    })
                    .when(!selected.is_empty(), |el| {
                        el.child(secondary_btn_small(
                            t,
                            "bot-space-arch-restore-sel",
                            t.tr("Restore", "恢复"),
                            Some("ArrowReloadHorizontalIcon"),
                            cx,
                            move |this, _, cx| {
                                this.send_space_unarchive(&bot_restore, restore_ids.clone(), cx);
                            },
                        ))
                        .child(danger_btn(
                            t,
                            "bot-space-arch-delete-sel",
                            t.tr("Delete permanently", "永久删除"),
                            false,
                            cx,
                            move |this, window, cx| {
                                this.confirm_delete_requests(
                                    bot_del.clone(),
                                    selected.clone(),
                                    window,
                                    cx,
                                );
                            },
                        ))
                    }),
            )
    }

    fn render_rich_task_card(
        &self,
        bot_id: &str,
        req: &RichBotRequest,
        idx: usize,
        filter: TaskSubFilter,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_archived_view = filter == TaskSubFilter::Archived;
        let checked = self.live_bots.space.selected_archived.contains(&req.id);
        let req_id_toggle = req.id.clone();

        let (status_bg, status_fg) = match req.status.as_str() {
            "delivered" if req.needs_delivery_choice() => (t.c("warning-tint"), t.c("warning")),
            "delivered" => (t.c("success-tint"), t.c("success")),
            "running" | "received" => (t.c("info-tint"), t.c("info")),
            "waiting_user" | "approval_timeout" => (t.c("warning-tint"), t.c("warning")),
            "failed" => (t.c("danger-tint"), t.c("danger")),
            _ => (t.c("bg-subtle"), t.c("text-secondary")),
        };

        let mut head = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.0))
                    .when(is_archived_view && req.can_delete, |el| {
                        el.child(
                            div()
                                .id(("bot-space-arch-chk", idx))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this
                                        .live_bots
                                        .space
                                        .selected_archived
                                        .remove(&req_id_toggle)
                                    {
                                        this.live_bots
                                            .space
                                            .selected_archived
                                            .insert(req_id_toggle.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(kettu_checkbox(checked, t)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(req.title.clone()),
                    ),
            );

        let mut badges = row()
            .flex_wrap()
            .gap(px(5.0))
            .child(pill_badge(
                request_status_label(&req.status, t),
                status_bg,
                status_fg,
            ))
            .child(pill_badge(
                request_source_label(&req.source_kind, t),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ));
        if let Some(branch) = req.branch.as_deref() {
            badges = badges.child(pill_badge(
                branch.to_owned(),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
        if let Some(err_kind) = req.error_kind.as_deref() {
            badges = badges.child(pill_badge(
                request_error_kind_label(err_kind, t),
                t.c("danger-tint"),
                t.c("danger"),
            ));
        }
        head = head.child(badges);

        let place = if req.workspace {
            t.tr("Bot workspace", "Bot 工作区").to_owned()
        } else if !req.project_name.is_empty() {
            req.project_name.clone()
        } else {
            req.target_host_name.clone()
        };

        let mut card = col()
            .w_full()
            .p(px(11.0))
            .gap(px(8.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(
                if req.needs_delivery_choice() || req.status == "waiting_user" {
                    t.c("warning")
                } else {
                    t.c("border-subtle")
                },
            )
            .bg(t.c("bg-app"))
            .child(head)
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(place),
            );

        if let Some(note) = req.waiting_title.as_deref().or(req.summary.as_deref()) {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(note.to_owned()),
            );
        }

        if let Some(delivery) = req.delivery.as_ref() {
            card = card.child(self.render_delivery_block(bot_id, &req.id, delivery, idx, cx));
        }

        // Action row: retry, queue priority, host move, archive/unarchive, cleanup, copy/detach, delete.
        let mut acts = row().flex_wrap().gap(px(6.0));
        if req.can_retry {
            let bot = bot_id.to_owned();
            let rid = req.id.clone();
            acts = acts.child(primary_btn_small(
                t,
                ("bot-space-retry", idx),
                t.tr("Retry", "重试"),
                true,
                cx,
                move |this, _, cx| {
                    this.send_retry_pending(&bot, rid.clone(), cx);
                },
            ));
        }
        if req.can_move_to_front {
            let bot = bot_id.to_owned();
            let rid = req.id.clone();
            acts = acts.child(secondary_btn_small(
                t,
                ("bot-space-front", idx),
                t.tr("Move to front", "移到最前"),
                Some("ArrowUp01Icon"),
                cx,
                move |this, _, cx| {
                    this.send_move_to_front(&bot, rid.clone(), cx);
                },
            ));
        }
        if req.can_move_host {
            let targets: Vec<_> = self
                .live_bots
                .space
                .effective_targets()
                .iter()
                .filter(|target| target.online && target.host_id != req.target_host_id)
                .cloned()
                .collect();
            for (ti, target) in targets.into_iter().enumerate() {
                let bot = bot_id.to_owned();
                let rid = req.id.clone();
                let target_host_id = target.host_id.clone();
                let lbl = if t.zh {
                    format!("换到 {}", target.name)
                } else {
                    format!("Move to {}", target.name)
                };
                acts = acts.child(secondary_btn_small(
                    t,
                    ("bot-space-move-host", idx * 16 + ti),
                    &lbl,
                    None,
                    cx,
                    move |this, _, cx| {
                        this.send_move_request(&bot, rid.clone(), target_host_id.clone(), cx);
                    },
                ));
            }
        }
        if req.session_id.is_some() && !req.archived {
            let bot_copy = bot_id.to_owned();
            let rid_copy = req.id.clone();
            let proj_copy = req.project_name.clone();
            let bot_detach = bot_id.to_owned();
            let rid_detach = req.id.clone();
            acts = acts
                .child(secondary_btn_small(
                    t,
                    ("bot-space-copy-sess", idx),
                    t.tr("Copy as my session", "复制为我的会话"),
                    Some("Copy01Icon"),
                    cx,
                    move |this, window, cx| {
                        this.confirm_copy_as_my_session(
                            bot_copy.clone(),
                            rid_copy.clone(),
                            proj_copy.clone(),
                            window,
                            cx,
                        );
                    },
                ))
                .child(ghost_btn_small(
                    t,
                    ("bot-space-detach-sess", idx),
                    t.tr("Detach to project", "移到项目列表"),
                    cx,
                    move |this, _, cx| {
                        this.send_detach_session(&bot_detach, rid_detach.clone(), cx);
                    },
                ));
        }
        if req.can_archive {
            let bot = bot_id.to_owned();
            let rid = req.id.clone();
            acts = acts.child(ghost_btn_small(
                t,
                ("bot-space-archive-one", idx),
                t.tr("Dismiss", "忽略"),
                cx,
                move |this, _, cx| {
                    this.send_space_archive(&bot, vec![rid.clone()], cx);
                },
            ));
        }
        if !req.archived && (req.is_active() || req.is_not_done() || req.needs_delivery_choice()) {
            let bot = bot_id.to_owned();
            let req_clone = req.clone();
            acts = acts.child(ghost_btn_small(
                t,
                ("bot-space-cleanup-one", idx),
                if req.needs_cleanup_confirm {
                    t.tr("Stop & clean up", "停止并清理")
                } else {
                    t.tr("Clean up", "清理")
                },
                cx,
                move |this, window, cx| {
                    this.cleanup_space_request(bot.clone(), &req_clone, window, cx);
                },
            ));
        }
        if req.archived {
            let bot_rest = bot_id.to_owned();
            let rid_rest = req.id.clone();
            acts = acts.child(secondary_btn_small(
                t,
                ("bot-space-unarchive-one", idx),
                t.tr("Restore", "恢复"),
                Some("ArrowReloadHorizontalIcon"),
                cx,
                move |this, _, cx| {
                    this.send_space_unarchive(&bot_rest, vec![rid_rest.clone()], cx);
                },
            ));
            if req.can_delete {
                let bot_del = bot_id.to_owned();
                let rid_del = req.id.clone();
                acts = acts.child(ghost_btn_small(
                    t,
                    ("bot-space-del-req", idx),
                    t.tr("Delete", "删除"),
                    cx,
                    move |this, window, cx| {
                        this.confirm_delete_requests(
                            bot_del.clone(),
                            vec![rid_del.clone()],
                            window,
                            cx,
                        );
                    },
                ));
            }
        }

        card.child(acts)
    }

    fn render_delivery_block(
        &self,
        bot_id: &str,
        request_id: &str,
        delivery: &DeliveryInfo,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let outcome = delivery_outcome_label(&delivery.outcome_kind, delivery.pr_number, t);

        let mut meta = row().flex_wrap().gap(px(6.0)).child(pill_badge(
            outcome,
            if delivery.needs_choice {
                t.c("warning-tint")
            } else if delivery.outcome_kind == "merged" {
                t.c("success-tint")
            } else {
                t.c("bg-subtle")
            },
            if delivery.needs_choice {
                t.c("warning")
            } else if delivery.outcome_kind == "merged" {
                t.c("success")
            } else {
                t.c("text-secondary")
            },
        ));
        if let (Some(add), Some(rem)) = (delivery.added, delivery.removed) {
            meta = meta.child(pill_badge(
                format!("+{add} / -{rem}"),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ));
        }
        if let Some(files) = delivery.files {
            meta = meta.child(pill_badge(
                if t.zh {
                    format!("{files} 个文件")
                } else {
                    format!("{files} file(s)")
                },
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ));
        }
        for chk in &delivery.checks {
            let label = match chk.count {
                Some(n) => format!("{} ({n})", chk.name),
                None => chk.name.clone(),
            };
            meta = meta.child(pill_badge(
                label,
                if chk.ok {
                    t.c("success-tint")
                } else {
                    t.c("danger-tint")
                },
                if chk.ok {
                    t.c("success")
                } else {
                    t.c("danger")
                },
            ));
        }

        let mut block = col()
            .w_full()
            .p(px(9.0))
            .gap(px(6.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(delivery.summary.clone()),
            )
            .child(meta);

        if let Some(rule) = delivery.rule.as_deref() {
            block = block.child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!("ROLE.md 交付规则：{rule}")
                    } else {
                        format!("ROLE.md rule: {rule}")
                    }),
            );
        }

        if !delivery.steps.is_empty() {
            let mut steps_row = row().flex_wrap().gap(px(5.0));
            for step in &delivery.steps {
                let (bg, fg) = match step.state.as_str() {
                    "done" => (t.c("success-tint"), t.c("success")),
                    "failed" => (t.c("danger-tint"), t.c("danger")),
                    "running" => (t.c("info-tint"), t.c("info")),
                    _ => (t.c("bg-subtle"), t.c("text-tertiary")),
                };
                steps_row = steps_row.child(pill_badge(delivery_step_label(step, t), bg, fg));
            }
            block = block.child(steps_row);
        }

        if let Some(stuck) = delivery.stuck_step.as_deref() {
            let msg = if delivery.stuck_failed {
                if t.zh {
                    format!("交付步骤失败：{stuck}")
                } else {
                    format!("Delivery step failed: {stuck}")
                }
            } else if t.zh {
                format!("交付尚未走完：{stuck}")
            } else {
                format!("Delivery stopped before: {stuck}")
            };
            block = block.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("warning"))
                    .child(msg),
            );
        }

        let mut d_acts = row().flex_wrap().gap(px(6.0));
        if delivery.needs_choice && !delivery.held {
            if let Some(base) = delivery.base.as_deref() {
                let bot = bot_id.to_owned();
                let rid = request_id.to_owned();
                let label = if t.zh {
                    format!("合并到 {base}")
                } else {
                    format!("Merge into {base}")
                };
                d_acts = d_acts.child(primary_btn_small(
                    t,
                    ("bot-deliv-merge", idx),
                    &label,
                    true,
                    cx,
                    move |this, _, cx| {
                        this.send_delivery_action(&bot, rid.clone(), "merge", cx);
                    },
                ));
            }
            let bot_pr = bot_id.to_owned();
            let rid_pr = request_id.to_owned();
            let bot_disc = bot_id.to_owned();
            let rid_disc = request_id.to_owned();
            d_acts = d_acts
                .child(secondary_btn_small(
                    t,
                    ("bot-deliv-pr", idx),
                    t.tr("Push & PR", "推送并开 PR"),
                    None,
                    cx,
                    move |this, _, cx| {
                        this.send_delivery_action(&bot_pr, rid_pr.clone(), "push_pr", cx);
                    },
                ))
                .child(ghost_btn_small(
                    t,
                    ("bot-deliv-discard", idx),
                    t.tr("Discard", "丢弃"),
                    cx,
                    move |this, _, cx| {
                        this.send_delivery_action(&bot_disc, rid_disc.clone(), "discard", cx);
                    },
                ));
        }
        if delivery.can_hold {
            let bot = bot_id.to_owned();
            let rid = request_id.to_owned();
            d_acts = d_acts.child(secondary_btn_small(
                t,
                ("bot-deliv-hold", idx),
                t.tr("Hold merge", "先别合"),
                None,
                cx,
                move |this, _, cx| {
                    this.send_delivery_action(&bot, rid.clone(), "hold", cx);
                },
            ));
        }
        if delivery.can_continue {
            let bot = bot_id.to_owned();
            let rid = request_id.to_owned();
            d_acts = d_acts.child(primary_btn_small(
                t,
                ("bot-deliv-continue", idx),
                t.tr("Continue merge", "继续合并"),
                true,
                cx,
                move |this, _, cx| {
                    this.send_delivery_action(&bot, rid.clone(), "continue", cx);
                },
            ));
        }

        block.child(d_acts)
    }

    fn render_space_handoffs(&self, bot_id: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(snap) = self.live_bots.space.tasks.as_ref() else {
            return col();
        };

        let mut wrap = col().w_full().gap(px(10.0));

        // Interactive Handoff composer to pass a job to another Bot via `bots.handoff`.
        let eligible: Vec<_> = snap.other_bots.iter().filter(|b| !b.paused).collect();
        if eligible.is_empty() {
            wrap = wrap.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Create another active Bot to hand off work between Bots.",
                        "创建另一个未暂停的 Bot 后，即可在这里发起跨 Bot 交接。",
                    )),
            );
        } else {
            let selected_target = self.live_bots.space.handoff_target_bot_id.as_deref();
            let mut target_chips = row().flex_wrap().gap(px(6.0));
            for (ti, other) in eligible.iter().enumerate() {
                let oid = other.id.clone();
                let active = selected_target == Some(other.id.as_str());
                target_chips = target_chips.child(
                    chip_btn(
                        ("bot-space-ho-target", ti),
                        format!("{} (@{})", other.name, other.handle),
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.space.handoff_target_bot_id = Some(oid.clone());
                        cx.notify();
                    })),
                );
            }
            let can_submit = selected_target.is_some()
                && self
                    .live_bots
                    .space
                    .handoff_input
                    .as_ref()
                    .is_some_and(|e| !e.read(cx).value().trim().is_empty());
            let bot_ho = bot_id.to_owned();

            let mut composer = col()
                .w_full()
                .p(px(12.0))
                .gap(px(8.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Hand off to another Bot", "交接给其他 Bot")),
                )
                .child(target_chips);

            if let Some(inp) = self.live_bots.space.handoff_input.as_ref() {
                composer = composer.child(
                    row()
                        .w_full()
                        .gap(px(8.0))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .h(px(32.0))
                                .px(px(10.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .bg(t.c("bg-surface"))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Input::new(inp)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .w_full()
                                        .text_size(px(12.5))
                                        .px_0()
                                        .py_0(),
                                ),
                        )
                        .child(
                            action_btn(
                                "bot-space-ho-submit",
                                Some("ArrowUpRight01Icon"),
                                t.tr("Hand off", "发起交接"),
                                can_submit,
                                t,
                            )
                            .when(!can_submit, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if can_submit {
                                        this.submit_bot_handoff(&bot_ho, cx);
                                    }
                                },
                            )),
                        ),
                );
            }
            wrap = wrap.child(composer);
        }

        if snap.handoffs.is_empty() {
            return wrap.child(empty_card(
                "ArrowUpRight01Icon",
                t.tr("No handoffs yet", "暂无交接记录"),
                t.tr(
                    "Jobs handed between this Bot and other Bots appear here with live status.",
                    "此 Bot 与其他 Bot 之间的协作交接任务会显示在这里。",
                ),
                t,
            ));
        }

        for (hi, ho) in snap.handoffs.iter().enumerate() {
            let (bg, fg, status_lbl) = match ho.status.as_str() {
                "running" => (t.c("info-tint"), t.c("info"), t.tr("Working", "进行中")),
                "completed" => (
                    t.c("success-tint"),
                    t.c("success"),
                    t.tr("Handed back", "已交回"),
                ),
                _ => (t.c("danger-tint"), t.c("danger"), t.tr("Failed", "未完成")),
            };
            let route = if ho.from_bot_id.as_deref() == Some(bot_id) {
                if t.zh {
                    format!("交给 {}", ho.to_bot_name)
                } else {
                    format!("Handed to {}", ho.to_bot_name)
                }
            } else {
                let from_name = ho.from_bot_name.as_deref().unwrap_or("Bot");
                if t.zh {
                    format!("{from_name} 转交给 {}", ho.to_bot_name)
                } else {
                    format!("Passed from {from_name} to {}", ho.to_bot_name)
                }
            };
            wrap = wrap.child(
                row()
                    .id(("bot-space-ho-row", hi))
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .px(px(11.0))
                    .py(px(9.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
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
                                    .child(ho.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(route),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon(
                                if ho.status == "completed" {
                                    "CheckmarkCircle02Icon"
                                } else {
                                    "ArrowUpRight01Icon"
                                },
                                13.5,
                                fg,
                            ))
                            .child(pill_badge(status_lbl, bg, fg)),
                    ),
            );
        }
        wrap
    }
}
