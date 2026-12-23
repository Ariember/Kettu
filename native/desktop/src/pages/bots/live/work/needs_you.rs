//! Unified upstream-aligned `Needs you` section (`RequestWaitingUser`, `RequestDelivery`,
//! `GrantAsk`, `ChannelReply`, `ChannelGroup`, `MemoryProposal`, `WorkflowNeedsYou`,
//! `ChatWaiting`) and active `WorkflowRow` list for the live Bot `Work` tab.

use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px};

use crate::{
    Workbench,
    bots_live::{LiveBot, LiveBotGrantAsk, grant_level_label},
    host::live as host_live,
    pages::kit::{action_btn, pill_badge, surface_card},
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};

use super::model::{
    BotNeedsYouItem, BotNeedsYouSummary, WorkChannelGroupAsk, WorkChannelReplyWait,
    WorkChatWaiting, WorkMemoryProposal, WorkRichRequest, WorkWorkflowTask,
};

impl Workbench {
    /// Renders the unified `Needs you` section at the top of the `Work` tab.
    pub(super) fn render_work_needs_you_section(
        &self,
        bot: &LiveBot,
        summary: &BotNeedsYouSummary,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let total = summary.total();

        let mut header = row()
            .flex_wrap()
            .gap(px(6.0))
            .pt(px(4.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("warning"))
                    .child(t.tr("Needs you", "待你处理")),
            )
            .child(pill_badge(
                total.to_string(),
                t.c("warning-tint"),
                t.c("warning"),
            ));

        let category_pills: [(&str, &str, usize); 7] = [
            ("Delivery", "待交付", summary.request_delivery),
            ("Waiting", "待确认", summary.request_waiting),
            ("Grants", "待授权", summary.grant_asks),
            ("Chats", "待回复对话", summary.chats_waiting),
            (
                "Channels",
                "渠道待审",
                summary.channel_replies + summary.channel_groups,
            ),
            ("Memory", "记忆提议", summary.memory_proposals),
            ("Workflows", "工作流", summary.workflows),
        ];
        for (en, zh, count) in category_pills {
            if count > 0 {
                let lbl: SharedString = if t.zh {
                    format!("{zh} {count}").into()
                } else {
                    format!("{en} {count}").into()
                };
                header = header.child(pill_badge(lbl, t.c("bg-subtle"), t.c("text-secondary")));
            }
        }

        let mut section = col().w_full().gap(px(8.0)).child(header);
        for (idx, item) in summary.items.iter().enumerate() {
            let card = match item {
                BotNeedsYouItem::RequestDelivery { request, .. } => {
                    self.render_needs_you_delivery_card(bot, request, idx, busy, cx)
                }
                BotNeedsYouItem::RequestWaitingUser { request, .. } => {
                    self.render_needs_you_waiting_request_card(bot, request, idx, busy, cx)
                }
                BotNeedsYouItem::GrantAsk {
                    ask, request_title, ..
                } => self.render_needs_you_grant_ask_card(
                    bot,
                    ask,
                    request_title.as_deref(),
                    idx,
                    busy,
                    cx,
                ),
                BotNeedsYouItem::ChannelReply { reply, .. } => {
                    self.render_needs_you_channel_reply_card(reply, idx, busy, cx)
                }
                BotNeedsYouItem::ChannelGroup { group, .. } => {
                    self.render_needs_you_channel_group_card(bot, group, idx, busy, cx)
                }
                BotNeedsYouItem::MemoryProposal { proposal, .. } => {
                    self.render_needs_you_memory_proposal_card(&bot.id, proposal, idx, busy, cx)
                }
                BotNeedsYouItem::WorkflowNeedsYou { workflow, .. } => {
                    self.render_workflow_row_card(workflow, true, idx, cx)
                }
                BotNeedsYouItem::ChatWaiting { chat, .. } => {
                    self.render_needs_you_chat_waiting_card(chat, idx, cx)
                }
            };
            section = section.child(card);
        }
        section
    }

    fn render_needs_you_delivery_card(
        &self,
        bot: &LiveBot,
        req: &WorkRichRequest,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mark = host_live::mark(&req.agent_id);
        let place: SharedString = if req.workspace {
            t.tr("Bot workspace", "Bot 工作区").into()
        } else if !req.project_name.is_empty() {
            req.project_name.clone().into()
        } else {
            t.tr("This computer", "本机").into()
        };
        let sid_open = req
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sid_view = sid_open.clone();
        let is_inspected = sid_view.is_some() && self.live_bots.inspect_work_session_id == sid_view;
        let space_extras = self.render_bot_space_request_extra_actions(&req.bot_id, &req.id, cx);
        let has_space_extras = space_extras.is_some();
        let bid_clean = bot.id.clone();
        let req_clean = req.clone();

        let mut card = surface_card(t)
            .p(px(13.0))
            .gap(px(8.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.0))
                            .child(icon(mark, 14.0, agent_mark_color(mark, t)))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(req.title.clone()),
                            )
                            .child(pill_badge(
                                t.tr("Delivery", "待交付"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .when_some(sid_open, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("ny-deliv-open", idx),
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
                            .when_some(sid_view, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("ny-deliv-view", idx),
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
                            .when(!has_space_extras, |el| {
                                el.child(
                                    action_btn(
                                        ("ny-deliv-clean", idx),
                                        Some("Delete02Icon"),
                                        t.tr("Clean up", "清理工作树"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.55))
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
                            }),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(pill_badge(place, t.c("bg-subtle"), t.c("text-secondary")))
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
                    }),
            );

        if let Some(delivery) = req.delivery.as_ref() {
            card = card.child(self.render_work_delivery_section(req, delivery, idx, "ny", cx));
        }
        if let Some(extra_row) = space_extras {
            card = card.child(extra_row);
        }
        card
    }

    fn render_needs_you_waiting_request_card(
        &self,
        bot: &LiveBot,
        req: &WorkRichRequest,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mark = host_live::mark(&req.agent_id);
        let desc = req
            .waiting_title
            .as_deref()
            .or(req.summary.as_deref())
            .unwrap_or_else(|| {
                t.tr(
                    "Waiting for your approval or reply before continuing.",
                    "正在等待你的确认或回复后继续执行。",
                )
            });
        let sid_open = req
            .session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sid_view = sid_open.clone();
        let is_inspected = sid_view.is_some() && self.live_bots.inspect_work_session_id == sid_view;
        let space_extras = self.render_bot_space_request_extra_actions(&req.bot_id, &req.id, cx);
        let has_space_extras = space_extras.is_some();
        let bid_cancel = bot.id.clone();
        let rid_cancel = req.id.clone();
        let bid_clean = bot.id.clone();
        let req_clean = req.clone();
        let matching_chat = sid_open.as_deref().and_then(|sid| {
            bot.chats
                .iter()
                .find(|c| c.session_id.as_deref() == Some(sid))
                .map(|c| c.id.clone())
        });

        surface_card(t)
            .p(px(13.0))
            .gap(px(8.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.0))
                            .child(icon(mark, 14.0, agent_mark_color(mark, t)))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(req.title.clone()),
                            )
                            .child(pill_badge(
                                t.tr("Waiting for you", "等你确认"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .when_some(matching_chat, |el, cid| {
                                el.child(
                                    action_btn(
                                        ("ny-wait-chat", idx),
                                        Some("BubbleChatIcon"),
                                        t.tr("Handle in chat", "去对话处理"),
                                        true,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.work_open_bot_chat(cid.clone(), window, cx);
                                        },
                                    )),
                                )
                            })
                            .when_some(sid_open, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("ny-wait-open", idx),
                                        Some("ArrowUpRight01Icon"),
                                        t.tr("Open session", "打开会话"),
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
                            .when_some(sid_view, |el, sid| {
                                el.child(
                                    action_btn(
                                        ("ny-wait-view", idx),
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
                            .when(!has_space_extras, |el| {
                                el.child(
                                    action_btn(
                                        ("ny-wait-clean", idx),
                                        Some("Delete02Icon"),
                                        t.tr("Stop & clean up", "停止并清理"),
                                        false,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.55))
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
                            .child(
                                action_btn(
                                    ("ny-wait-cancel", idx),
                                    Some("Cancel01Icon"),
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if !busy {
                                            this.cancel_live_bot_request(
                                                bid_cancel.clone(),
                                                rid_cancel.clone(),
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .line_height(px(17.5))
                    .text_color(t.c("text-secondary"))
                    .child(desc.to_owned()),
            )
            .when_some(space_extras, |el, extra_row| el.child(extra_row))
    }

    fn render_needs_you_grant_ask_card(
        &self,
        bot: &LiveBot,
        ask: &LiveBotGrantAsk,
        request_title: Option<&str>,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let desc: SharedString = if ask.kind == "ssh" {
            let alias = ask
                .ssh_alias
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&ask.host_name);
            if t.zh {
                format!("请求访问 SSH 服务器「{alias}」").into()
            } else {
                format!("Requests SSH server \"{alias}\"").into()
            }
        } else if ask.kind == "handoff" {
            let handle = ask
                .handoff_handle
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&ask.host_name);
            if t.zh {
                format!("请求把工作交接给 @{handle}").into()
            } else {
                format!("Requests handoff to @{handle}").into()
            }
        } else if ask.unregister_project_only {
            if let Some(proj) = ask.project_name.as_deref() {
                if t.zh {
                    format!("请求从侧栏移除项目「{proj}」").into()
                } else {
                    format!("Requests removing project \"{proj}\" from sidebar").into()
                }
            } else {
                let count = ask.unregister_project_count.unwrap_or(1);
                if t.zh {
                    format!("请求从侧栏移除 {count} 个项目").into()
                } else {
                    format!("Requests removing {count} project(s) from sidebar").into()
                }
            }
        } else if ask.register_project_only {
            let name = ask.project_name.as_deref().unwrap_or(&ask.host_name);
            if t.zh {
                format!("请求将目录「{name}」登记为项目并授权").into()
            } else {
                format!("Requests registering \"{name}\" as a project").into()
            }
        } else if ask.existing_folder_grant_level.is_some() {
            let name = ask.project_name.as_deref().unwrap_or(&ask.host_name);
            if t.zh {
                format!("请求将已授权目录「{name}」迁移为项目授权").into()
            } else {
                format!("Requests migrating folder \"{name}\" to a project grant").into()
            }
        } else {
            let name = ask.project_name.as_deref().unwrap_or(&ask.host_name);
            let lvl = grant_level_label(&ask.level, t);
            if t.zh {
                format!("请求「{name}」的 {lvl} 权限").into()
            } else {
                format!("Requests {lvl} access to \"{name}\"").into()
            }
        };

        let heading: SharedString = request_title
            .filter(|s| !s.is_empty())
            .map(|s| s.to_owned().into())
            .unwrap_or_else(|| desc.clone());

        let bid = bot.id.clone();
        let sid = ask.session_id.clone();
        let eid = ask.entry_id.clone();
        let kind = ask.kind.clone();
        let level_opt = (!ask.level.is_empty()).then(|| ask.level.clone());
        let mut acts = row().flex_wrap().gap(px(6.0));

        if ask.kind == "ssh" {
            let (b1, s1, e1, k1) = (bid.clone(), sid.clone(), eid.clone(), kind.clone());
            let (b2, s2, e2, k2) = (bid.clone(), sid.clone(), eid.clone(), kind.clone());
            acts = acts
                .child(
                    action_btn(
                        ("ny-grant-once", idx),
                        None,
                        t.tr("Allow once", "仅本次允许"),
                        false,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_live_bot_grant_ask(
                            b1.clone(),
                            s1.clone(),
                            e1.clone(),
                            k1.clone(),
                            "allow_once",
                            None,
                            false,
                            false,
                            cx,
                        );
                    })),
                )
                .child(
                    action_btn(
                        ("ny-grant-perm", idx),
                        Some("Tick02Icon"),
                        t.tr("Always allow", "始终允许"),
                        true,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_live_bot_grant_ask(
                            b2.clone(),
                            s2.clone(),
                            e2.clone(),
                            k2.clone(),
                            "allow_permanent",
                            None,
                            false,
                            false,
                            cx,
                        );
                    })),
                );
        } else if ask.kind == "handoff" {
            let (b1, s1, e1, k1) = (bid.clone(), sid.clone(), eid.clone(), kind.clone());
            acts = acts.child(
                action_btn(
                    ("ny-grant-ho", idx),
                    Some("Tick02Icon"),
                    t.tr("Allow handoff", "允许交接"),
                    true,
                    t,
                )
                .when(busy, |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.answer_live_bot_grant_ask(
                        b1.clone(),
                        s1.clone(),
                        e1.clone(),
                        k1.clone(),
                        "allow_once",
                        None,
                        false,
                        false,
                        cx,
                    );
                })),
            );
        } else if ask.project_name.is_some() && ask.unregister_project_only {
            let (b1, s1, e1, k1) = (bid.clone(), sid.clone(), eid.clone(), kind.clone());
            acts = acts.child(
                action_btn(
                    ("ny-grant-unreg", idx),
                    Some("Tick02Icon"),
                    t.tr("Remove from sidebar", "从侧栏移除"),
                    true,
                    t,
                )
                .when(busy, |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.answer_live_bot_grant_ask(
                        b1.clone(),
                        s1.clone(),
                        e1.clone(),
                        k1.clone(),
                        "allow_permanent",
                        None,
                        false,
                        true,
                        cx,
                    );
                })),
            );
        } else if ask.project_name.is_some() && ask.register_project_only {
            let (b1, s1, e1, k1, l1) = (
                bid.clone(),
                sid.clone(),
                eid.clone(),
                kind.clone(),
                level_opt.clone(),
            );
            acts = acts.child(
                action_btn(
                    ("ny-grant-reg", idx),
                    Some("Tick02Icon"),
                    t.tr("Add as project & allow", "登记项目并允许"),
                    true,
                    t,
                )
                .when(busy, |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.answer_live_bot_grant_ask(
                        b1.clone(),
                        s1.clone(),
                        e1.clone(),
                        k1.clone(),
                        "allow_permanent",
                        l1.clone(),
                        true,
                        false,
                        cx,
                    );
                })),
            );
        } else if ask.project_name.is_some() {
            let (b1, s1, e1, k1, l1) = (
                bid.clone(),
                sid.clone(),
                eid.clone(),
                kind.clone(),
                level_opt.clone(),
            );
            let (b2, s2, e2, k2, l2) = (
                bid.clone(),
                sid.clone(),
                eid.clone(),
                kind.clone(),
                level_opt.clone(),
            );
            let perm_label = if ask.existing_folder_grant_level.is_some() {
                t.tr("Migrate to project", "迁移为项目授权")
            } else {
                t.tr("Always allow", "始终允许")
            };
            acts = acts
                .child(
                    action_btn(
                        ("ny-grant-t-once", idx),
                        None,
                        t.tr("Allow once", "仅本次允许"),
                        false,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_live_bot_grant_ask(
                            b1.clone(),
                            s1.clone(),
                            e1.clone(),
                            k1.clone(),
                            "allow_once",
                            l1.clone(),
                            false,
                            false,
                            cx,
                        );
                    })),
                )
                .child(
                    action_btn(
                        ("ny-grant-t-perm", idx),
                        Some("Tick02Icon"),
                        perm_label,
                        true,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_live_bot_grant_ask(
                            b2.clone(),
                            s2.clone(),
                            e2.clone(),
                            k2.clone(),
                            "allow_permanent",
                            l2.clone(),
                            false,
                            false,
                            cx,
                        );
                    })),
                );
        }

        let (bd, sd, ed, kd) = (bid, sid.clone(), eid, kind);
        acts = acts.child(
            action_btn(
                ("ny-grant-decline", idx),
                Some("Cancel01Icon"),
                t.tr("Decline", "拒绝"),
                false,
                t,
            )
            .when(busy, |el| el.opacity(0.55))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.answer_live_bot_grant_ask(
                    bd.clone(),
                    sd.clone(),
                    ed.clone(),
                    kd.clone(),
                    "decline",
                    None,
                    false,
                    false,
                    cx,
                );
            })),
        );

        if let Some(cid_open) = bot
            .chats
            .iter()
            .find(|c| c.session_id.as_deref() == Some(sid.as_str()))
            .map(|c| c.id.clone())
        {
            acts = acts.child(
                action_btn(
                    ("ny-grant-chat", idx),
                    Some("BubbleChatIcon"),
                    t.tr("Handle in chat", "去对话处理"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.work_open_bot_chat(cid_open.clone(), window, cx);
                })),
            );
        }

        let host_label: SharedString = if !ask.host_name.is_empty() {
            ask.host_name.clone().into()
        } else {
            t.tr("This computer", "本机").into()
        };

        surface_card(t)
            .p(px(13.0))
            .gap(px(7.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(7.0))
                    .child(icon("Shield01Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(heading),
                    )
                    .child(pill_badge(
                        t.tr("Access grant", "权限审批"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    ))
                    .child(pill_badge(
                        host_label,
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            )
            .when(request_title.is_some(), |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(desc),
                )
            })
            .child(acts)
    }

    /// Upstream `ReplyRow` attention card: held group reply waiting for owner confirmation,
    /// wired directly to `Workbench::answer_bot_pending_reply` and `jump_to_bot_pending_reply`.
    fn render_needs_you_channel_reply_card(
        &self,
        reply: &WorkChannelReplyWait,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title: SharedString = if t.zh {
            format!("待审核回复 · {}", reply.chat_title).into()
        } else {
            format!("Reply waiting for review · {}", reply.chat_title).into()
        };
        let detail: SharedString = if !reply.preview.is_empty() {
            reply.preview.clone().into()
        } else if t.zh {
            format!("发往「{}」的群回复正在等你确认后再发出。", reply.chat_title).into()
        } else {
            format!(
                "A reply for \"{}\" is held until you approve sending it.",
                reply.chat_title
            )
            .into()
        };

        let ch_idx = reply.channel_index;
        let item_idx = reply.item_index;
        let can_open_chat = reply.can_open_chat;

        let acts = row()
            .flex_wrap()
            .gap(px(6.0))
            .child(
                action_btn(
                    ("ny-ch-reply-send", idx),
                    Some("Tick02Icon"),
                    t.tr("Send", "确认发送"),
                    true,
                    t,
                )
                .when(busy, |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.answer_bot_pending_reply(ch_idx, item_idx, true, cx);
                })),
            )
            .child(
                action_btn(
                    ("ny-ch-reply-keep", idx),
                    None,
                    t.tr("Keep in Kettu", "留在 Kettu"),
                    false,
                    t,
                )
                .when(busy, |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.answer_bot_pending_reply(ch_idx, item_idx, false, cx);
                })),
            )
            .child(
                action_btn(
                    ("ny-ch-reply-open", idx),
                    Some(if can_open_chat {
                        "BubbleChatIcon"
                    } else {
                        "ArrowUpRight01Icon"
                    }),
                    if can_open_chat {
                        t.tr("Handle in chat", "去对话处理")
                    } else {
                        t.tr("Review & edit", "查看与编辑")
                    },
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.jump_to_bot_pending_reply(ch_idx, item_idx, can_open_chat, cx);
                })),
            );

        surface_card(t)
            .p(px(13.0))
            .gap(px(7.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(7.0))
                    .child(icon("Message01Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(pill_badge(
                        t.tr("Channel reply", "待审群回复"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    ))
                    .when(!reply.channel_title.is_empty(), |el| {
                        el.child(pill_badge(
                            reply.channel_title.clone(),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        ))
                    }),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(detail),
            )
            .when_some(reply.error.as_deref(), |el, err| {
                el.child(
                    row()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .text_color(t.c("danger"))
                        .child(icon("Alert02Icon", 12.5, t.c("danger")))
                        .child(err.to_owned()),
                )
            })
            .child(acts)
    }

    /// Upstream `GroupRow` attention card: external group asking to admit this Bot,
    /// wired directly to `Workbench::answer_bot_asking_group` and `jump_to_bot_channel`.
    fn render_needs_you_channel_group_card(
        &self,
        bot: &LiveBot,
        group: &WorkChannelGroupAsk,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let title: SharedString = if t.zh {
            format!("「{}」请求邀请 {} 入群", group.group_name, bot.name).into()
        } else {
            format!("\"{}\" wants {} to join", group.group_name, bot.name).into()
        };
        let ch_idx = group.channel_index;
        let item_idx = group.item_index;

        surface_card(t)
            .p(px(13.0))
            .gap(px(7.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(7.0))
                    .child(icon("BubbleChatIcon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(pill_badge(
                        t.tr("Group request", "入群审批"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    ))
                    .when(!group.channel_title.is_empty(), |el| {
                        el.child(pill_badge(
                            group.channel_title.clone(),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        ))
                    }),
            )
            .when(!group.ask_text.is_empty(), |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(group.ask_text.clone()),
                )
            })
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            ("ny-ch-grp-join", idx),
                            Some("Tick02Icon"),
                            t.tr("Join", "同意加入"),
                            true,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_bot_asking_group(ch_idx, item_idx, true, cx);
                        })),
                    )
                    .child(
                        action_btn(
                            ("ny-ch-grp-dec", idx),
                            Some("Cancel01Icon"),
                            t.tr("Decline", "拒绝"),
                            false,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_bot_asking_group(ch_idx, item_idx, false, cx);
                        })),
                    )
                    .child(
                        action_btn(
                            ("ny-ch-grp-channel", idx),
                            Some("ArrowUpRight01Icon"),
                            t.tr("Channel settings", "查看渠道"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.jump_to_bot_channel(ch_idx, cx);
                        })),
                    ),
            )
    }

    /// Pending Bot memory proposal attention card wired directly to `bots_live::space`.
    fn render_needs_you_memory_proposal_card(
        &self,
        bot_id: &str,
        prop: &WorkMemoryProposal,
        idx: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let desc: SharedString = if prop.description.is_empty() {
            t.tr(
                "Proposed from an outside session — requires your approval before saving.",
                "外部会话提议写入的 Bot 记忆，需要你确认后才会保存。",
            )
            .into()
        } else {
            prop.description.clone().into()
        };
        let b_rem = bot_id.to_owned();
        let s_rem = prop.session_id.clone();
        let e_rem = prop.entry_id.clone();
        let b_skip = bot_id.to_owned();
        let s_skip = prop.session_id.clone();
        let e_skip = prop.entry_id.clone();

        surface_card(t)
            .p(px(13.0))
            .gap(px(7.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(7.0))
                    .child(icon("Notebook01Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(prop.title.clone()),
                    )
                    .child(pill_badge(
                        t.tr("Memory proposal", "记忆提议"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(desc),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            ("ny-mem-rem", idx),
                            Some("Tick02Icon"),
                            t.tr("Remember", "记下"),
                            true,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !busy {
                                this.answer_bot_space_memory_proposal(
                                    &b_rem,
                                    s_rem.clone(),
                                    e_rem.clone(),
                                    "remember",
                                    cx,
                                );
                            }
                        })),
                    )
                    .child(
                        action_btn(
                            ("ny-mem-skip", idx),
                            Some("Cancel01Icon"),
                            t.tr("Skip", "不记"),
                            false,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !busy {
                                this.answer_bot_space_memory_proposal(
                                    &b_skip,
                                    s_skip.clone(),
                                    e_skip.clone(),
                                    "skip",
                                    cx,
                                );
                            }
                        })),
                    ),
            )
    }

    /// Upstream `ChatWaitingRow` attention card: open non-archived Bot chat waiting on a card.
    fn render_needs_you_chat_waiting_card(
        &self,
        chat: &WorkChatWaiting,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let desc: SharedString = if t.zh {
            format!("此对话中有 {} 条待你确认的卡片或提问。", chat.waiting_count).into()
        } else if chat.waiting_count == 1 {
            "1 item in this chat is waiting for your reply.".into()
        } else {
            format!(
                "{} items in this chat are waiting for your reply.",
                chat.waiting_count
            )
            .into()
        };
        let cid = chat.chat_id.clone();
        let sid = chat.session_id.clone();

        surface_card(t)
            .p(px(13.0))
            .gap(px(7.0))
            .border_color(t.c("warning"))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(7.0))
                    .child(icon("BubbleChatIcon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(chat.title.clone()),
                    )
                    .child(pill_badge(
                        t.tr("Waiting chat", "等待对话"),
                        t.c("warning-tint"),
                        t.c("warning"),
                    )),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(desc),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            ("ny-chat-open", idx),
                            Some("BubbleChatIcon"),
                            t.tr("Handle in chat", "去对话处理"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.work_open_bot_chat(cid.clone(), window, cx);
                            },
                        )),
                    )
                    .child(
                        action_btn(
                            ("ny-chat-thread", idx),
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open thread", "打开会话"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_live_bot_session_in_thread(&sid, window, cx);
                            },
                        )),
                    ),
            )
    }

    /// Upstream `WorkflowRow` card (used both in `Needs you` when `needs_you == true` and in
    /// `Working & queued` when running without waiting).
    pub(super) fn render_workflow_row_card(
        &self,
        wf: &WorkWorkflowTask,
        attention: bool,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let wf_id = wf.id.clone();
        let step_line: Option<SharedString> = if wf.step_total > 0 {
            let progress = if t.zh {
                format!("步骤 {}/{}", wf.step_done.min(wf.step_total), wf.step_total)
            } else {
                format!("Step {}/{}", wf.step_done.min(wf.step_total), wf.step_total)
            };
            Some(match wf.active_step_name.as_deref() {
                Some(name) if !name.is_empty() => format!("{progress} · {name}").into(),
                _ => progress.into(),
            })
        } else {
            wf.active_step_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_owned().into())
        };

        let mut card = surface_card(t).p(px(13.0)).gap(px(7.0));
        if attention {
            card = card.border_color(t.c("warning"));
        }

        card.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(7.0))
                        .child(icon(
                            "WorkflowSquare01Icon",
                            14.0,
                            if attention {
                                t.c("warning")
                            } else {
                                t.c("info")
                            },
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(wf.title.clone()),
                        )
                        .child(pill_badge(
                            if attention {
                                t.tr("Workflow needs you", "工作流待你处理")
                            } else {
                                t.tr("Workflow running", "工作流运行中")
                            },
                            if attention {
                                t.c("warning-tint")
                            } else {
                                t.c("info-tint")
                            },
                            if attention {
                                t.c("warning")
                            } else {
                                t.c("info")
                            },
                        )),
                )
                .child(
                    action_btn(
                        (
                            if attention {
                                "ny-wf-open"
                            } else {
                                "wk-wf-open"
                            },
                            idx,
                        ),
                        Some("ArrowUpRight01Icon"),
                        t.tr("Open workflow", "打开工作流"),
                        attention,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_tasks(Some(wf_id.clone()), window, cx);
                    })),
                ),
        )
        .when_some(step_line, |el, line| {
            el.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(line),
            )
        })
        .child(
            row()
                .flex_wrap()
                .gap(px(6.0))
                .when(!wf.workflow_name.is_empty(), |el| {
                    el.child(pill_badge(
                        wf.workflow_name.clone(),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                })
                .when(!wf.project_name.is_empty(), |el| {
                    el.child(pill_badge(
                        wf.project_name.clone(),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ))
                })
                .when_some(wf.branch.as_deref(), |el, branch| {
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
                }),
        )
    }

    /// Renders active (running, non-waiting) Bot-owned workflow runs.
    pub(super) fn render_work_running_workflows_section(
        &self,
        workflows: &[WorkWorkflowTask],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let running: Vec<&WorkWorkflowTask> = workflows
            .iter()
            .filter(|w| w.running && !w.needs_you)
            .collect();
        if running.is_empty() {
            return None;
        }
        let t = self.theme;
        let mut wrap = col().w_full().gap(px(8.0)).child(
            row()
                .gap(px(8.0))
                .pt(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Workflow runs", "工作流运行")),
                )
                .child(pill_badge(
                    running.len().to_string(),
                    t.c("info-tint"),
                    t.c("info"),
                )),
        );
        for (wi, wf) in running.into_iter().enumerate() {
            wrap = wrap.child(self.render_workflow_row_card(wf, false, wi, cx));
        }
        Some(wrap)
    }
}
