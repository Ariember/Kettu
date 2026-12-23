//! Live Bot Work tab: unified upstream-aligned `Needs you` section (waiting requests,
//! delivery decisions, grant asks, waiting Bot chats, pending channel replies & group asks,
//! memory proposals, waiting workflows), reusable Space delivery cards (`Merge` / `Push & PR` /
//! `Open PR` / `Hold` / `Continue` / `Discard`) and extra request actions (`Move to computer`,
//! `Detach to project`, `Clean up`), running `WorkflowRow` list, `Archived` work view,
//! day-grouped `BotWorkRecord` historical overview, watch-only transcript inspection, and
//! cursor-based older-work loading.

mod actions;
mod delivery;
pub(crate) mod model;
mod needs_you;
mod record;

pub(crate) use model::{BotNeedsYouSummary, WorkTabExtras};

use gpui::{Context, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use gpui_component::input::{Input, Textarea};

use crate::{
    Workbench,
    bots_live::{
        LiveBot, MutationKind, WorkFilter, WorkGroup, WorkSourceFilter, bots_error_label,
        grant_level_label, request_error_kind_label, request_source_label, request_status_label,
        space::space_error_label,
    },
    host::live::{self as host_live, Availability},
    pages::kit::{
        action_btn, chip_btn, empty_card, kettu_checkbox, pill_badge, seg_btn, seg_track,
        surface_card,
    },
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};

use super::request_status_colors;
use model::{
    WorkChannelGroupAsk, WorkChannelReplyWait, WorkHostTarget, WorkMemoryProposal, WorkRichRequest,
    WorkSubView, WorkWorkflowTask, aggregate_bot_needs_you, collect_bot_session_ids,
    matches_work_search, merge_work_requests, session_wait_snapshots,
};

pub(super) struct WorkView {
    extras: WorkTabExtras,
    requests: Vec<WorkRichRequest>,
    needs_you: BotNeedsYouSummary,
    pub(super) badge: usize,
}

impl Workbench {
    /// Ensures live delivery/task metadata, pending memory proposals, channel pending replies &
    /// asking groups, and Bot-owned workflow summaries are loaded on demand for `bot_id` without
    /// triggering workspace file scans or duplicate RPCs.
    pub(crate) fn ensure_live_bot_work(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bot_space_work_loaded(bot_id, window, cx);
        self.ensure_bot_channels_for_work(bot_id, cx);
        self.ensure_live_tasks_loaded(cx);
    }

    /// Builds a live `WorkTabExtras` snapshot for `bot` directly from `bots_live::space`,
    /// `bots_live::channels`, and `tasks_live`, avoiding duplicate caches and double counting.
    pub(crate) fn build_live_bot_work_extras(&self, bot: &LiveBot) -> WorkTabExtras {
        let space = self.bot_space_work_snapshot(&bot.id);
        let rich_requests: Vec<WorkRichRequest> = space
            .requests
            .iter()
            .map(WorkRichRequest::from_space_request)
            .collect();
        let targets: Vec<WorkHostTarget> = space
            .targets
            .iter()
            .map(WorkHostTarget::from_space_target)
            .collect();
        let memory_proposals: Vec<WorkMemoryProposal> = space
            .proposals
            .iter()
            .map(WorkMemoryProposal::from_space_proposal)
            .collect();

        let mut channel_replies = Vec::new();
        let mut channel_groups = Vec::new();
        if let Some(pending) = self.bot_channel_pending_for(&bot.id) {
            channel_replies = pending
                .pending_replies
                .into_iter()
                .map(|r| WorkChannelReplyWait {
                    channel_index: r.channel_index,
                    item_index: r.reply_index,
                    channel_title: r.channel_title,
                    chat_title: r.chat_title,
                    preview: r.body_preview,
                    error: r.error,
                    can_open_chat: r.can_open_chat,
                    created_at: r.created_at,
                })
                .collect();
            channel_groups = pending
                .asking_groups
                .into_iter()
                .map(|g| WorkChannelGroupAsk {
                    channel_index: g.channel_index,
                    item_index: g.group_index,
                    channel_title: g.channel_title,
                    group_name: g.group_name,
                    ask_text: g.ask_text,
                    created_at: g.at,
                })
                .collect();
        }

        let bot_sids = collect_bot_session_ids(bot, &self.live_bots.requests, &rich_requests);
        let workflows: Vec<WorkWorkflowTask> = self
            .live_tasks
            .running_workflows_for_sessions(&bot_sids)
            .into_iter()
            .map(|task| WorkWorkflowTask {
                id: task.id.to_owned(),
                title: task.title.to_owned(),
                workflow_name: task.workflow_name.to_owned(),
                project_name: task.project_name.to_owned(),
                branch: task.branch.map(str::to_owned),
                active_step_name: task.active_step_name.map(str::to_owned),
                step_done: task.step_done,
                step_total: task.step_total,
                running: task.running,
                needs_you: task.needs_you,
                updated_at: u64::try_from(task.updated_at).unwrap_or(0),
            })
            .collect();

        WorkTabExtras {
            space_loaded: space.loaded || space.needs_you.total > 0,
            space_busy: space.busy,
            space_error: space.error,
            rich_requests,
            targets,
            memory_proposals,
            channel_replies,
            channel_groups,
            workflows,
        }
    }

    pub(super) fn live_bot_work_view(&self, bot: &LiveBot) -> WorkView {
        let extras = self.build_live_bot_work_extras(bot);
        let requests =
            merge_work_requests(&bot.id, &self.live_bots.requests, &extras.rich_requests);
        let session_waits = session_wait_snapshots(&self.sessions);
        let needs_you = aggregate_bot_needs_you(bot, &requests, &extras, &session_waits);
        let badge = model::work_badge_count(bot, &requests, &extras, &needs_you);
        WorkView {
            extras,
            requests,
            needs_you,
            badge,
        }
    }

    pub(super) fn render_live_bot_work_tab(
        &self,
        bot: &LiveBot,
        view: WorkView,
        cx: &mut Context<Self>,
    ) -> Div {
        let WorkView {
            extras,
            requests: all_requests,
            needs_you,
            badge: tasks_badge,
        } = view;
        let t = self.theme;
        let ui = self.work_ui_snapshot(&bot.id, cx);
        let filter = self.live_bots.work_filter;
        let source_filter = self.live_bots.work_source_filter;
        let search_query = self
            .live_bots
            .work_search_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_ascii_lowercase())
            .unwrap_or_default();
        let busy = self.live_bots.is_mutating() || extras.space_busy || ui.is_busy_for(&bot.id);

        let effective_targets: Vec<WorkHostTarget> = if !extras.targets.is_empty() {
            extras.targets.clone()
        } else {
            self.live_bots
                .resources_targets
                .iter()
                .map(WorkHostTarget::from_resource_target)
                .collect()
        };

        let non_archived: Vec<&WorkRichRequest> =
            all_requests.iter().filter(|r| !r.archived).collect();
        let archived_count = all_requests.iter().filter(|r| r.archived).count();
        let ended_count = non_archived.iter().filter(|r| r.can_archive).count();
        let total_needs_you = needs_you.total();

        let bid_tab_tasks = bot.id.clone();
        let bid_tab_arch = bot.id.clone();
        let bid_tab_rec = bot.id.clone();
        let bid_sync = bot.id.clone();
        let space_loaded = extras.space_loaded;

        let view_bar = row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                seg_track(t)
                    .child(
                        seg_btn(
                            "live-bot-work-sub-tasks",
                            t.tr("Work", "工作"),
                            (tasks_badge > 0).then_some(tasks_badge),
                            ui.sub_view == WorkSubView::Tasks,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_work_ui(&bid_tab_tasks, cx, |st| {
                                st.sub_view = WorkSubView::Tasks;
                            });
                        })),
                    )
                    .child(
                        seg_btn(
                            "live-bot-work-sub-archived",
                            t.tr("Archived", "已归档"),
                            (archived_count > 0).then_some(archived_count),
                            ui.sub_view == WorkSubView::Archived,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_work_ui(&bid_tab_arch, cx, |st| {
                                st.sub_view = WorkSubView::Archived;
                            });
                        })),
                    )
                    .child(
                        seg_btn(
                            "live-bot-work-sub-record",
                            t.tr("Work record", "工作总览"),
                            (!all_requests.is_empty()).then_some(all_requests.len()),
                            ui.sub_view == WorkSubView::Record,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_work_ui(&bid_tab_rec, cx, |st| {
                                st.sub_view = WorkSubView::Record;
                            });
                        })),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            "live-bot-work-sync-extras",
                            Some("RefreshIcon"),
                            if space_loaded {
                                t.tr("Refresh", "刷新")
                            } else {
                                t.tr("Sync deliveries", "同步交付状态")
                            },
                            false,
                            t,
                        )
                        .when(busy, |b| b.opacity(0.55))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if !busy {
                                    if space_loaded {
                                        this.refresh_bot_space_work(&bid_sync, cx);
                                        this.ensure_bot_channels_for_work(&bid_sync, cx);
                                        this.refresh_live_tasks(cx);
                                    } else {
                                        this.ensure_live_bot_work(&bid_sync, window, cx);
                                    }
                                }
                            },
                        )),
                    )
                    .when(ui.sub_view == WorkSubView::Tasks && ended_count > 0, |el| {
                        let bid_arch_done = bot.id.clone();
                        el.child(
                            action_btn(
                                "live-bot-work-archive-done",
                                Some("Archive01Icon"),
                                t.tr("Archive done", "归档已完成"),
                                false,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.archive_done_live_bot_requests(bid_arch_done.clone(), cx);
                                },
                            )),
                        )
                    })
                    .when(!bot.paused, |el| {
                        el.child(
                            action_btn(
                                "live-bot-work-dispatch-toggle",
                                Some("Add01Icon"),
                                t.tr("Dispatch work", "派发工作"),
                                self.live_bots.dispatch_open,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.dispatch_open = !this.live_bots.dispatch_open;
                                cx.notify();
                            })),
                        )
                    }),
            );

        let mut search_and_source_row = row().flex_wrap().justify_between().gap(px(8.0));
        if let Some(search_ent) = &self.live_bots.work_search_input {
            search_and_source_row = search_and_source_row.child(
                row()
                    .w(px(220.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .child(icon("Search01Icon", 12.5, t.c("text-tertiary")))
                    .child(
                        Input::new(search_ent)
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
        let mut src_chips = row().flex_wrap().gap(px(5.0));
        for (si, sf) in WorkSourceFilter::ALL.into_iter().enumerate() {
            src_chips = src_chips.child(
                chip_btn(
                    ("live-bot-work-src", si),
                    sf.label(t),
                    source_filter == sf,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_bots.work_source_filter = sf;
                    cx.notify();
                })),
            );
        }
        search_and_source_row = search_and_source_row.child(src_chips);

        let active_err_label = ui
            .work_error
            .as_deref()
            .map(|code| bots_error_label(code, t))
            .or_else(|| {
                extras
                    .space_error
                    .as_deref()
                    .map(|code| space_error_label(code, t))
            });
        let work_err_banner = active_err_label.map(|label| {
            let bid_err = bot.id.clone();
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(t.c("danger-border"))
                .bg(t.c("danger-tint"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(7.0))
                        .child(icon("Alert02Icon", 14.0, t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(label),
                        ),
                )
                .child(
                    action_btn(
                        "live-bot-work-dismiss-err",
                        Some("Cancel01Icon"),
                        t.tr("Dismiss", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_work_ui(&bid_err, cx, |st| {
                            st.work_error = None;
                        });
                        this.clear_bot_space_work_error(cx);
                    })),
                )
        });

        let dispatch_card = (self.live_bots.dispatch_open && !bot.paused)
            .then(|| self.render_live_bot_dispatch_card(bot, cx));

        let undo_archived_banner = self
            .live_bots
            .last_archived_requests
            .as_ref()
            .filter(|(bid, ids)| bid == &bot.id && !ids.is_empty())
            .cloned()
            .map(|(bid_u, ids_u)| {
                let count = ids_u.len();
                let msg: SharedString = if t.zh {
                    format!("已归档 {count} 条工作记录").into()
                } else {
                    format!("Archived {count} work item(s)").into()
                };
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(msg),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-work-undo-arch",
                                    Some("ArrowReloadHorizontalIcon"),
                                    t.tr("Undo", "撤销"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.unarchive_live_bot_requests(
                                            bid_u.clone(),
                                            ids_u.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-work-dismiss-undo",
                                    Some("Cancel01Icon"),
                                    t.tr("Dismiss", "关闭"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.last_archived_requests = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
            });

        let delete_req_confirm = self
            .live_bots
            .confirm_delete_request
            .as_ref()
            .filter(|(bid, _)| bid == &bot.id)
            .and_then(|(_, rid)| {
                all_requests
                    .iter()
                    .find(|r| r.id == *rid)
                    .map(|r| r.title.clone())
            })
            .map(|req_title| {
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("danger"))
                            .child(if t.zh {
                                format!("永久删除工作记录「{req_title}」？")
                            } else {
                                format!("Delete work record \"{req_title}\"?")
                            }),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This removes the finished record and its linked work session permanently.",
                                "将永久移除该已结束工作记录及其关联工作会话，无法恢复。",
                            )),
                    )
                    .child(
                        row()
                            .justify_end()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-work-del-cancel",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_bots.confirm_delete_request = None;
                                    cx.notify();
                                })),
                            )
                            .child(
                                action_btn(
                                    "live-bot-work-del-confirm",
                                    Some("Delete02Icon"),
                                    t.tr("Delete", "确认删除"),
                                    true,
                                    t,
                                )
                                .bg(t.c("danger"))
                                .when(busy, |el| el.opacity(0.55))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_delete_live_bot_request(cx);
                                })),
                            ),
                    )
            });

        let cleanup_confirm = ui
            .confirm_cleanup
            .as_ref()
            .filter(|c| c.bot_id == bot.id)
            .map(|c| self.render_work_cleanup_confirm(c, busy, cx));

        let bulk_delete_confirm = ui
            .confirm_bulk_delete
            .as_ref()
            .filter(|c| c.bot_id == bot.id)
            .map(|c| self.render_work_bulk_delete_confirm(c, busy, cx));

        let copy_work_confirm = self
            .live_bots
            .confirm_copy_work_session
            .as_ref()
            .filter(|(bid, _, _)| bid == &bot.id)
            .cloned()
            .map(|(_, _, work_title)| {
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("border-strong"))
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(if t.zh {
                                format!("将「{work_title}」复制为你的会话？")
                            } else {
                                format!("Copy \"{work_title}\" as your own session?")
                            }),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Stops the Bot's work session if running and copies its conversation into a regular session you control.",
                                "若仍在运行将先停止该工作会话，并把对话复制为一个由你直接控制的常规会话。",
                            )),
                    )
                    .child(
                        row()
                            .justify_end()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-work-copy-cancel",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_bots.confirm_copy_work_session = None;
                                    cx.notify();
                                })),
                            )
                            .child(
                                action_btn(
                                    "live-bot-work-copy-confirm",
                                    Some("Copy01Icon"),
                                    t.tr("Copy & take over", "复制并接管"),
                                    true,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.55))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_copy_live_bot_work_session(cx);
                                })),
                            ),
                    )
            });

        let mut wrap = col()
            .w_full()
            .gap(px(10.0))
            .child(view_bar)
            .child(search_and_source_row)
            .when_some(work_err_banner, |el, b| el.child(b))
            .when_some(undo_archived_banner, |el, b| el.child(b))
            .when_some(delete_req_confirm, |el, c| el.child(c))
            .when_some(cleanup_confirm, |el, c| el.child(c))
            .when_some(bulk_delete_confirm, |el, c| el.child(c))
            .when_some(copy_work_confirm, |el, c| el.child(c))
            .when_some(dispatch_card, |el, card| el.child(card));

        if let Some(inspected) = self.live_bots.inspect_work_session_id.as_deref() {
            wrap = wrap.child(self.render_live_transcript_card(
                &bot.id,
                Some(inspected),
                true,
                false,
                cx,
            ));
        }

        if ui.sub_view == WorkSubView::Archived {
            return wrap.child(self.render_work_archived_view(
                bot,
                &all_requests,
                &ui,
                &search_query,
                busy,
                cx,
            ));
        }

        if ui.sub_view == WorkSubView::Record {
            wrap = wrap.child(self.render_work_record_view(
                bot,
                &all_requests,
                &ui,
                &search_query,
                busy,
                cx,
            ));
            return self.append_load_more_work_button(wrap, bot, cx);
        }

        let needs_label: SharedString = if total_needs_you > 0 {
            if t.zh {
                format!("待你处理 ({total_needs_you})").into()
            } else {
                format!("Needs you ({total_needs_you})").into()
            }
        } else {
            t.tr("Needs you", "待你处理").into()
        };

        let items: Vec<&WorkRichRequest> = non_archived
            .into_iter()
            .filter(|r| match filter {
                WorkFilter::All => true,
                WorkFilter::NeedsYou => r.work_group() == WorkGroup::NeedsYou,
                WorkFilter::Active => r.is_active(),
                WorkFilter::Ended => !r.is_active() && !r.needs_delivery_choice(),
            })
            .filter(|r| matches_work_search(r, source_filter, &search_query))
            .collect();

        let filter_row = row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        chip_btn(
                            "live-bot-work-all",
                            t.tr("All", "全部"),
                            filter == WorkFilter::All,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.work_filter = WorkFilter::All;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "live-bot-work-needs-you",
                            needs_label,
                            filter == WorkFilter::NeedsYou,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.work_filter = WorkFilter::NeedsYou;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "live-bot-work-active",
                            t.tr("Active", "进行中"),
                            filter == WorkFilter::Active,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.work_filter = WorkFilter::Active;
                            cx.notify();
                        })),
                    )
                    .child(
                        chip_btn(
                            "live-bot-work-ended",
                            t.tr("Completed / Ended", "已结束"),
                            filter == WorkFilter::Ended,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.work_filter = WorkFilter::Ended;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!("共 {} 条工作记录", items.len())
                    } else {
                        format!("{} work items", items.len())
                    }),
            );

        wrap = wrap.child(filter_row);

        let show_needs_you =
            matches!(filter, WorkFilter::All | WorkFilter::NeedsYou) && total_needs_you > 0;
        if show_needs_you {
            wrap = wrap.child(self.render_work_needs_you_section(bot, &needs_you, busy, cx));
        }

        let running_wf_section = matches!(filter, WorkFilter::All | WorkFilter::Active)
            .then(|| self.render_work_running_workflows_section(&extras.workflows, cx))
            .flatten();
        let has_running_wf = running_wf_section.is_some();
        if let Some(wf_sec) = running_wf_section {
            wrap = wrap.child(wf_sec);
        }

        let non_needs_items: Vec<&WorkRichRequest> = items
            .into_iter()
            .filter(|r| !(show_needs_you && r.work_group() == WorkGroup::NeedsYou))
            .collect();

        if non_needs_items.is_empty() && !show_needs_you && !has_running_wf {
            return wrap.child(empty_card(
                "Clock01Icon",
                t.tr("No work items", "暂无工作记录"),
                t.tr(
                    "Work sessions, deliveries, waiting chats, and channel approvals for this Bot appear here.",
                    "此 Bot 派发的工作会话、交付卡片、等待对话与渠道待审都会显示在这里。",
                ),
                t,
            ));
        }

        let mut ri = 0usize;
        for group in WorkGroup::ALL {
            if show_needs_you && group == WorkGroup::NeedsYou {
                continue;
            }
            let group_items: Vec<&WorkRichRequest> = non_needs_items
                .iter()
                .copied()
                .filter(|r| r.work_group() == group)
                .collect();
            if group_items.is_empty() {
                continue;
            }
            let (grp_bg, grp_fg) = match group {
                WorkGroup::NeedsYou => (t.c("warning-tint"), t.c("warning")),
                WorkGroup::WorkingQueued => (t.c("info-tint"), t.c("info")),
                WorkGroup::Completed => (t.c("success-tint"), t.c("success")),
                WorkGroup::NotDone => (t.c("bg-subtle"), t.c("text-secondary")),
            };
            wrap = wrap.child(
                row()
                    .gap(px(8.0))
                    .pt(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(group.label(t)),
                    )
                    .child(pill_badge(group_items.len().to_string(), grp_bg, grp_fg)),
            );

            for req in group_items {
                let idx = ri;
                ri += 1;
                wrap = wrap.child(self.render_work_request_card(
                    req,
                    &effective_targets,
                    ui.move_picker_req_id.as_deref() == Some(req.id.as_str()),
                    idx,
                    busy,
                    cx,
                ));
            }
        }

        let outgoing_handoffs: Vec<_> = bot
            .handoffs
            .iter()
            .filter(|h| h.to_bot_id != bot.id)
            .take(12)
            .collect();
        if !outgoing_handoffs.is_empty() {
            wrap = wrap.child(
                row()
                    .gap(px(8.0))
                    .pt(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Handed off to other Bots", "交接给其他 Bot 的任务")),
                    )
                    .child(pill_badge(
                        outgoing_handoffs.len().to_string(),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            );
            for (hi, h) in outgoing_handoffs.into_iter().enumerate() {
                let target_bot = self.live_bots.bots.iter().find(|b| b.id == h.to_bot_id);
                let target_name = target_bot
                    .map(|b| b.name.clone())
                    .unwrap_or_else(|| h.to_bot_id.clone());
                let target_id_open = target_bot.map(|b| b.id.clone());
                let (st_bg, st_fg, st_lbl) = match h.status.as_str() {
                    "running" => (t.c("info-tint"), t.c("info"), t.tr("Working", "进行中")),
                    "completed" => (t.c("success-tint"), t.c("success"), t.tr("Done", "已完成")),
                    _ => (t.c("danger-tint"), t.c("danger"), t.tr("Failed", "失败")),
                };
                wrap = wrap.child(
                    surface_card(t).p(px(12.0)).gap(px(6.0)).child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(h.title.clone()),
                                    )
                                    .child(pill_badge(
                                        format!("→ {target_name}"),
                                        t.c("bg-subtle"),
                                        t.c("text-secondary"),
                                    ))
                                    .child(pill_badge(st_lbl, st_bg, st_fg)),
                            )
                            .when_some(target_id_open, |el, tid| {
                                el.child(
                                    action_btn(
                                        ("live-bot-handoff-open", hi),
                                        Some("ArrowUpRight01Icon"),
                                        t.tr("Open Bot", "查看该 Bot"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.select_live_bot(tid.clone(), window, cx);
                                        },
                                    )),
                                )
                            }),
                    ),
                );
            }
        }

        self.append_load_more_work_button(wrap, bot, cx)
    }

    fn render_work_request_card(
        &self,
        req: &WorkRichRequest,
        targets: &[WorkHostTarget],
        move_picker_open: bool,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (st_bg, st_fg) = request_status_colors(&req.status, t);
        let mark = host_live::mark(&req.agent_id);
        let agent_name = self.live_bot_agent_label(&req.agent_id);
        let target_label: SharedString = if req.workspace {
            t.tr("Bot workspace", "Bot 工作区").into()
        } else if req.remote_host {
            if req.project_name.is_empty() {
                if !req.target_host_name.is_empty() {
                    req.target_host_name.clone().into()
                } else {
                    t.tr("Remote computer", "远程电脑").into()
                }
            } else {
                let host_tag = if !req.target_host_name.is_empty() {
                    req.target_host_name.as_str()
                } else {
                    t.tr("Remote", "远程")
                };
                format!("{} · {host_tag}", req.project_name).into()
            }
        } else if req.extra_folder {
            format!("{} · {}", req.project_name, t.tr("Folder", "文件夹")).into()
        } else if !req.project_name.is_empty() {
            req.project_name.clone().into()
        } else if !req.target_host_name.is_empty() {
            req.target_host_name.clone().into()
        } else {
            t.tr("This computer", "本机").into()
        };

        let cancelling = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::CancelRequest(id)) if id == &req.id
        );
        let space_extras = self.render_bot_space_request_extra_actions(&req.bot_id, &req.id, cx);
        let has_space_extras = space_extras.is_some();

        let bid_cancel = req.bot_id.clone();
        let rid_cancel = req.id.clone();
        let bid_retry = req.bot_id.clone();
        let rid_retry = req.id.clone();
        let bid_front = req.bot_id.clone();
        let rid_front = req.id.clone();
        let bid_move = req.bot_id.clone();
        let rid_move = req.id.clone();
        let bid_detach = req.bot_id.clone();
        let rid_detach = req.id.clone();
        let bid_clean = req.bot_id.clone();
        let req_clean = req.clone();
        let bid_arch = req.bot_id.clone();
        let rid_arch = req.id.clone();
        let bid_del = req.bot_id.clone();
        let rid_del = req.id.clone();
        let bid_copy = req.bot_id.clone();
        let title_copy = req.title.clone();
        let sid_opt = req.session_id.clone();
        let sid_thread = sid_opt
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sid_copy = sid_thread.clone();
        let can_detach = sid_thread.is_some() && !req.archived && !req.workspace;
        let is_inspected = sid_opt.is_some() && self.live_bots.inspect_work_session_id == sid_opt;

        let mut card = surface_card(t)
            .p(px(14.0))
            .gap(px(8.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(req.title.clone()),
                            )
                            .child(pill_badge(
                                request_status_label(&req.status, t),
                                st_bg,
                                st_fg,
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .when_some(sid_thread, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-open-thread", idx),
                                        Some("ArrowUpRight01Icon"),
                                        t.tr("Open", "打开"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_live_bot_session_in_thread(&sid, window, cx);
                                        },
                                    )),
                                )
                            })
                            .when_some(sid_opt, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-view", idx),
                                        Some("Message01Icon"),
                                        if is_inspected {
                                            t.tr("Viewing", "查看中")
                                        } else {
                                            t.tr("View", "查看记录")
                                        },
                                        is_inspected,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_bots.inspect_work_session_id =
                                                Some(sid.clone());
                                            this.live_bots.clear_history_view();
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .when(req.can_retry, |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-retry", idx),
                                        Some("RefreshIcon"),
                                        t.tr("Retry", "重试"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.retry_live_bot_request(
                                                bid_retry.clone(),
                                                rid_retry.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(req.can_move_to_front, |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-front", idx),
                                        Some("ArrowUp01Icon"),
                                        t.tr("Move to front", "优先执行"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.move_live_bot_request_to_front(
                                                bid_front.clone(),
                                                rid_front.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(!has_space_extras && req.can_move_host, |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-move-host", idx),
                                        Some("ArrowDataTransferHorizontalIcon"),
                                        t.tr("Move to computer", "换电脑执行"),
                                        move_picker_open,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.update_work_ui(&bid_move, cx, |st| {
                                                if st.move_picker_req_id.as_deref()
                                                    == Some(rid_move.as_str())
                                                {
                                                    st.move_picker_req_id = None;
                                                } else {
                                                    st.move_picker_req_id = Some(rid_move.clone());
                                                }
                                            });
                                        },
                                    )),
                                )
                            })
                            .when_some(sid_copy, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-copy", idx),
                                        Some("Copy01Icon"),
                                        t.tr("Take over", "接管复制"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_bots.confirm_copy_work_session = Some((
                                                bid_copy.clone(),
                                                sid.clone(),
                                                title_copy.clone(),
                                            ));
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .when(!has_space_extras && can_detach, |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-detach", idx),
                                        Some("FolderOpenIcon"),
                                        t.tr("Move to project", "移到项目列表"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !busy {
                                                this.work_send_detach_session(
                                                    &bid_detach,
                                                    rid_detach.clone(),
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(req.can_cancel(), |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-cancel", idx),
                                        Some("Cancel01Icon"),
                                        if cancelling {
                                            t.tr("Cancelling…", "取消中…")
                                        } else {
                                            t.tr("Cancel", "取消")
                                        },
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.cancel_live_bot_request(
                                                bid_cancel.clone(),
                                                rid_cancel.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(!has_space_extras && req.can_cleanup(), |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-cleanup", idx),
                                        Some("Delete02Icon"),
                                        if req.has_undelivered_worktree {
                                            t.tr("Clean up worktree", "清理工作树")
                                        } else if req.needs_cleanup_confirm {
                                            t.tr("Stop & clean up", "停止并清理")
                                        } else {
                                            t.tr("Clean up", "清理")
                                        },
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !busy {
                                                this.work_request_cleanup(
                                                    &bid_clean, &req_clean, cx,
                                                );
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(req.can_archive, |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-arch", idx),
                                        Some("Archive01Icon"),
                                        t.tr("Archive", "归档"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.archive_live_bot_requests(
                                                bid_arch.clone(),
                                                vec![rid_arch.clone()],
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(req.can_delete, |el| {
                                el.child(
                                    action_btn(
                                        ("live-bot-work-del", idx),
                                        Some("Delete02Icon"),
                                        t.tr("Delete", "删除"),
                                        false,
                                        t,
                                    )
                                    .text_color(t.c("danger"))
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_bots.confirm_delete_request =
                                                Some((bid_del.clone(), rid_del.clone()));
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(
                        request_source_label(&req.source_kind, t),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                    .child(pill_badge(
                        target_label,
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                    .when_some(req.branch.as_deref(), |el, branch| {
                        el.child(
                            row()
                                .gap(px(4.0))
                                .px(px(7.0))
                                .h(px(20.0))
                                .rounded(px(999.0))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.0))
                                .text_color(t.c("text-secondary"))
                                .child(icon("GitBranchIcon", 11.0, t.c("text-tertiary")))
                                .child(branch.to_owned()),
                        )
                    })
                    .child(
                        row()
                            .gap(px(4.0))
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded(px(999.0))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(11.0))
                            .text_color(t.c("text-secondary"))
                            .child(icon(mark, 11.5, agent_mark_color(mark, t)))
                            .child(agent_name),
                    )
                    .when_some(req.level.as_deref(), |el, lvl| {
                        el.child(pill_badge(
                            grant_level_label(lvl, t),
                            t.c("info-tint"),
                            t.c("info"),
                        ))
                    }),
            )
            .when_some(
                req.waiting_title.as_deref().or(req.summary.as_deref()),
                |el, sum| {
                    el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(17.5))
                            .text_color(t.c("text-secondary"))
                            .child(sum.to_owned()),
                    )
                },
            )
            .when_some(req.error_kind.as_deref(), |el, err_kind| {
                el.child(
                    row()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(t.c("danger"))
                        .child(icon("Alert02Icon", 13.0, t.c("danger")))
                        .child(request_error_kind_label(err_kind, t)),
                )
            });

        if let Some(extra_row) = space_extras {
            card = card.child(extra_row);
        } else if move_picker_open && req.can_move_host {
            card = card.child(self.render_work_move_host_picker(req, targets, idx, busy, cx));
        }

        if let Some(delivery) = req.delivery.as_ref() {
            card = card.child(self.render_work_delivery_section(req, delivery, idx, "wk", cx));
        }

        card
    }

    fn append_load_more_work_button(
        &self,
        wrap: Div,
        bot: &LiveBot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if let Some(cursor) = self
            .live_bots
            .requests_before
            .get(&bot.id)
            .and_then(|c| c.clone())
        {
            let bid_more = bot.id.clone();
            wrap.child(
                row().justify_center().pt(px(4.0)).child(
                    action_btn(
                        "live-bot-work-load-more",
                        Some("ArrowDown01Icon"),
                        if self.live_bots.is_loading_more_requests() {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Load older work", "加载更早的工作记录")
                        },
                        false,
                        t,
                    )
                    .when(self.live_bots.is_loading_more_requests(), |el| {
                        el.opacity(0.55)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.load_more_live_bot_requests(bid_more.clone(), cursor.clone(), cx);
                    })),
                ),
            )
        } else {
            wrap
        }
    }

    fn render_live_bot_dispatch_card(&self, bot: &LiveBot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut target_projects: Vec<(Option<String>, String, String, String)> = Vec::new();
        for g in &bot.project_grants {
            let host_label = if g.host_id.is_none() {
                t.tr("This computer", "本机").to_string()
            } else if !g.host_name.is_empty() {
                g.host_name.clone()
            } else {
                g.host_id.clone().unwrap_or_default()
            };
            target_projects.push((
                g.host_id.clone(),
                host_label,
                g.path.clone(),
                g.name.clone(),
            ));
        }
        // Also include authorized extra folders (local & remote).
        for fg in &bot.folder_grants {
            if !target_projects
                .iter()
                .any(|(h, _, p, _)| h == &fg.host_id && p == &fg.path)
            {
                let host_label = if fg.host_id.is_none() {
                    t.tr("This computer", "本机").to_string()
                } else if !fg.host_name.is_empty() {
                    fg.host_name.clone()
                } else {
                    fg.host_id.clone().unwrap_or_default()
                };
                target_projects.push((
                    fg.host_id.clone(),
                    host_label,
                    fg.path.clone(),
                    format!("{} ({})", fg.name, t.tr("Folder", "目录")),
                ));
            }
        }
        // Also include projects on computers covered by a whole-computer grant.
        for cg in &bot.computer_grants {
            if let Some(target) = self
                .live_bots
                .resources_targets
                .iter()
                .find(|rt| rt.host_id == cg.host_id)
            {
                for proj in &target.projects {
                    if !target_projects
                        .iter()
                        .any(|(h, _, p, _)| h == &target.host_id && p == &proj.path)
                    {
                        target_projects.push((
                            target.host_id.clone(),
                            target.name.clone(),
                            proj.path.clone(),
                            proj.name.clone(),
                        ));
                    }
                }
            }
        }
        if bot.computer_grant_level.is_some()
            && let Some(live) = self.live.as_ref()
        {
            for proj in live.projects.iter().filter(|p| !p.missing) {
                if !target_projects
                    .iter()
                    .any(|(h, _, p, _)| h.is_none() && p == &proj.path)
                {
                    target_projects.push((
                        None,
                        t.tr("This computer", "本机").to_string(),
                        proj.path.clone(),
                        proj.name.clone(),
                    ));
                }
            }
        }

        let mut proj_row = row().flex_wrap().gap(px(6.0));
        if target_projects.is_empty() {
            proj_row = proj_row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Grant a local or remote project in Settings before dispatching work.",
                        "请先在「设置」中为该 Bot 授权至少一个本机或远程项目。",
                    )),
            );
        } else {
            for (pi, (hid, hname, ppath, pname)) in target_projects.into_iter().enumerate() {
                let selected = self.live_bots.dispatch_target_host == hid
                    && self.live_bots.dispatch_project_path.as_deref() == Some(ppath.as_str());
                let label: SharedString = if hid.is_some() {
                    format!("{pname} · {hname}").into()
                } else {
                    pname.into()
                };
                proj_row = proj_row.child(
                    chip_btn(("live-bot-disp-proj", pi), label, selected, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.live_bots.dispatch_target_host = hid.clone();
                            this.live_bots.dispatch_project_path = Some(ppath.clone());
                            cx.notify();
                        },
                    )),
                );
            }
        }

        let dispatching = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::Dispatch(id)) if id == &bot.id
        );
        let can_dispatch = self.live_bots.dispatch_project_path.is_some()
            && self
                .live_bots
                .dispatch_title_input
                .as_ref()
                .is_some_and(|e| !e.read(cx).value().trim().is_empty())
            && self
                .live_bots
                .dispatch_prompt_input
                .as_ref()
                .is_some_and(|e| !e.read(cx).value().trim().is_empty())
            && !self.live_bots.is_mutating();
        let bid = bot.id.clone();

        let mut card = surface_card(t)
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr(
                                "Dispatch work to an authorized project",
                                "向已授权项目派发工作",
                            )),
                    )
                    .child(
                        action_btn(
                            "live-bot-disp-close",
                            Some("Cancel01Icon"),
                            t.tr("Close", "收起"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.dispatch_open = false;
                            cx.notify();
                        })),
                    ),
            )
            .child(proj_row);

        if let Some(title_ent) = &self.live_bots.dispatch_title_input {
            card = card.child(
                row()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        Input::new(title_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if let Some(prompt_ent) = &self.live_bots.dispatch_prompt_input {
            card = card.child(
                div()
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        Textarea::new(prompt_ent)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .min_h(px(64.0))
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary")),
                    ),
            );
        }

        let active_disp_agent = self
            .live_bots
            .dispatch_agent_id
            .as_deref()
            .unwrap_or(&bot.agent_id);
        let usable_agents: Vec<(String, String)> = self
            .live
            .as_ref()
            .map(|l| {
                l.agents()
                    .iter()
                    .filter(|a| {
                        a.id != "fake-agent"
                            && matches!(a.state, Availability::Available | Availability::Unchecked)
                    })
                    .map(|a| (a.id.clone(), a.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut override_row = row().flex_wrap().gap(px(5.0)).child(
            chip_btn(
                "live-bot-disp-ag-def",
                t.tr("Bot default agent", "默认智能体"),
                self.live_bots.dispatch_agent_id.is_none(),
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.dispatch_agent_id = None;
                this.live_bots.dispatch_model = None;
                cx.notify();
            })),
        );
        for (ai, (ag_id, ag_name)) in usable_agents.into_iter().enumerate() {
            let sel = self.live_bots.dispatch_agent_id.as_deref() == Some(ag_id.as_str());
            let ag_clone = ag_id.clone();
            override_row = override_row.child(
                chip_btn(("live-bot-disp-ag", ai), ag_name, sel, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.live_bots.dispatch_agent_id = Some(ag_clone.clone());
                        this.live_bots.dispatch_model = None;
                        cx.notify();
                    },
                )),
            );
        }
        let disp_models = self
            .live_bots
            .agent_options_for(active_disp_agent)
            .map(|o| &o.models);
        let model_override_row = disp_models.filter(|m| !m.is_empty()).map(|models| {
            let mut mrow = row().flex_wrap().gap(px(5.0)).child(
                chip_btn(
                    "live-bot-disp-mod-def",
                    t.tr("Default model", "默认模型"),
                    self.live_bots.dispatch_model.is_none(),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_bots.dispatch_model = None;
                    cx.notify();
                })),
            );
            for (mi, choice) in models.iter().take(8).enumerate() {
                let sel = self.live_bots.dispatch_model.as_deref() == Some(choice.value.as_str());
                let val = choice.value.clone();
                mrow = mrow.child(
                    chip_btn(("live-bot-disp-mod", mi), choice.name.clone(), sel, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.live_bots.dispatch_model = Some(val.clone());
                            cx.notify();
                        }),
                    ),
                );
            }
            mrow
        });

        card = card
            .child(override_row)
            .when_some(model_override_row, |el, mr| el.child(mr));

        card.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .id("live-bot-disp-worktree")
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.dispatch_worktree = !this.live_bots.dispatch_worktree;
                            cx.notify();
                        }))
                        .child(kettu_checkbox(self.live_bots.dispatch_worktree, t))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "Run in an isolated Git worktree",
                                    "在独立 Git 工作树中运行",
                                )),
                        ),
                )
                .child(
                    action_btn(
                        "live-bot-disp-submit",
                        Some("ArrowUp01Icon"),
                        if dispatching {
                            t.tr("Dispatching…", "派发中…")
                        } else {
                            t.tr("Dispatch", "立即派发")
                        },
                        can_dispatch,
                        t,
                    )
                    .when(!can_dispatch, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if can_dispatch {
                            this.submit_live_bot_dispatch(bid.clone(), window, cx);
                        }
                    })),
                ),
        )
    }
}
