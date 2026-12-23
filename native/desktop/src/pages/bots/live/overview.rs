//! Live Bot Settings / Overview tab: interactive identity & inline ROLE.md editor with
//! conflict feedback, Memory & Space quick paths, agent/model/effort, chat permissions,
//! project/computer/folder/SSH/MCP grants, pending grant-hold confirmation, limits,
//! collaboration/privacy, notifications, channels, routines, and real home-computer transfer/backup.

mod avatar_card;
mod helpers;
mod memory_card;
mod role_card;

use gpui::{Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::input::Input;
use serde_json::{Map, Value, json};

use self::helpers::{HomeComputerInfo, platform_label, resolve_home_computer_info};
use crate::{
    Workbench,
    bots_live::{BotLevel, LiveBot, channel_state_label, grant_level_label, space::SpaceSection},
    host::live::{self as host_live, Availability},
    pages::kit::{action_btn, chip_btn, pill_badge, status_dot, surface_card},
    settings::controls::switch_btn,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};

const CONCURRENT_CHOICES: [u64; 8] = [1, 2, 3, 4, 5, 6, 8, 10];
const DAILY_CHOICES: [u64; 6] = [10, 20, 50, 100, 200, 500];
const TIME_LIMIT_CHOICES: [u64; 5] = [15, 30, 60, 120, 240];
const UNATTENDED_CHOICES: [u64; 4] = [5, 10, 20, 50];
const INACTIVITY_CHOICES: [u64; 5] = [5, 15, 30, 60, 120];

impl Workbench {
    fn overview_home_computer(&self) -> HomeComputerInfo {
        let local_env = std::env::var("COMPUTERNAME")
            .ok()
            .or_else(|| std::env::var("HOSTNAME").ok());
        resolve_home_computer_info(
            &self.live_bots.resources_targets,
            self.is_remote_workspace(),
            &self.sidebar.host_name,
            local_env.as_deref(),
            self.theme,
        )
    }

    pub(super) fn render_live_bot_overview_tab(
        &self,
        bot: &LiveBot,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let home = self.overview_home_computer();
        let mut wrap = col().w_full().gap(px(12.0));

        if !bot.grant_asks.is_empty() {
            wrap = wrap.child(self.render_grant_asks_card(bot, "ov", cx));
        }

        if !bot.grant_holds.is_empty() {
            wrap = wrap.child(self.render_grant_holds_card(bot, cx));
        }

        wrap = wrap
            .child(self.render_overview_identity_and_role_card(bot, &home, window, cx))
            .child(self.render_overview_memory_and_space_card(bot, cx))
            .child(self.render_overview_agent_and_permissions_card(bot, cx))
            .child(self.render_overview_resources_card(bot, &home, cx))
            .child(self.render_overview_ssh_grants_card(bot, cx))
            .child(self.render_overview_mcp_grants_card(bot, cx))
            .child(self.render_overview_limits_card(bot, cx))
            .child(self.render_overview_collab_card(bot, cx))
            .child(self.render_overview_notifications_card(bot, cx))
            .child(self.render_overview_channels_card(bot, cx))
            .child(self.render_overview_routines_card(bot, window, cx))
            .child(self.render_overview_computer_and_backup_card(bot, &home, cx));

        wrap
    }

    pub(super) fn render_grant_asks_card(
        &self,
        bot: &LiveBot,
        prefix: &'static str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut rows = col().gap(px(8.0));
        for (ai, ask) in bot.grant_asks.iter().enumerate() {
            let title: SharedString = if ask.kind == "ssh" {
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

            let meta: SharedString = if !ask.host_name.is_empty() {
                ask.host_name.clone().into()
            } else {
                t.tr("This computer", "本机").into()
            };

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
                            (SharedString::from(format!("ask-{prefix}-once")), ai),
                            None,
                            t.tr("Allow once", "仅本次允许"),
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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
                            (SharedString::from(format!("ask-{prefix}-perm")), ai),
                            Some("Tick02Icon"),
                            t.tr("Always allow", "始终允许"),
                            true,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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
                        (SharedString::from(format!("ask-{prefix}-handoff")), ai),
                        Some("Tick02Icon"),
                        t.tr("Allow handoff", "允许交接"),
                        true,
                        t,
                    )
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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
                        (SharedString::from(format!("ask-{prefix}-unreg")), ai),
                        Some("Tick02Icon"),
                        t.tr("Remove from sidebar", "从侧栏移除"),
                        true,
                        t,
                    )
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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
                        (SharedString::from(format!("ask-{prefix}-reg")), ai),
                        Some("Tick02Icon"),
                        t.tr("Add as project & allow", "登记项目并允许"),
                        true,
                        t,
                    )
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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
                            (SharedString::from(format!("ask-{prefix}-once")), ai),
                            None,
                            t.tr("Allow once", "仅本次允许"),
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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
                            (SharedString::from(format!("ask-{prefix}-perm")), ai),
                            Some("Tick02Icon"),
                            perm_label,
                            true,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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

            let matching_chat = bot
                .chats
                .iter()
                .find(|c| c.session_id.as_deref() == Some(ask.session_id.as_str()))
                .map(|c| c.id.clone());
            if let Some(cid_open) = matching_chat {
                acts = acts.child(
                    action_btn(
                        (SharedString::from(format!("ask-{prefix}-chat")), ai),
                        Some("Message01Icon"),
                        t.tr("Open chat", "打开对话"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_bots.detail_tab = crate::bots_live::LiveDetailTab::Chat;
                        this.select_live_bot_chat(cid_open.clone(), window, cx);
                    })),
                );
            } else if !ask.session_id.is_empty() {
                let sid_open = ask.session_id.clone();
                acts = acts.child(
                    action_btn(
                        (SharedString::from(format!("ask-{prefix}-sess")), ai),
                        Some("ArrowUpRight01Icon"),
                        t.tr("Open session", "打开会话"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_bot_session_in_thread(&sid_open, window, cx);
                    })),
                );
            }

            let (bd, sd, ed, kd) = (bid, sid, eid, kind);
            acts = acts.child(
                action_btn(
                    (SharedString::from(format!("ask-{prefix}-decline")), ai),
                    Some("Cancel01Icon"),
                    t.tr("Decline", "拒绝"),
                    false,
                    t,
                )
                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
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

            rows = rows.child(
                col()
                    .gap(px(8.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(meta),
                            ),
                    )
                    .child(acts),
            );
        }

        col()
            .w_full()
            .p(px(14.0))
            .gap(px(8.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(t.c("warning"))
            .bg(t.c("warning-tint"))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("Shield01Icon", 15.0, t.c("warning")))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Pending access requests", "待审批的临时访问请求")),
                    )
                    .child(pill_badge(
                        bot.grant_asks.len().to_string(),
                        t.c("bg-surface"),
                        t.c("warning"),
                    )),
            )
            .child(rows)
    }

    fn render_grant_holds_card(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let mut rows = col().gap(px(8.0));
        for (hi, hold) in bot.grant_holds.iter().enumerate() {
            let bid = bot.id.clone();
            let hid = hold.id.clone();
            let kind_label = match hold.kind.as_str() {
                "ssh" => t.tr("SSH server", "SSH 服务器"),
                "channel" => t.tr("Channel", "渠道"),
                "webhook" => t.tr("Webhook", "Webhook"),
                _ => t.tr("Grant", "授权"),
            };
            let detail: SharedString = match hold.was.as_deref() {
                Some(was) => if t.zh {
                    format!(
                        "{kind_label}「{}」权限从「{}」升级，确认后生效。",
                        hold.label,
                        grant_level_label(was, t)
                    )
                } else {
                    format!(
                        "{kind_label} \"{}\" was raised from {}. Confirm once to activate.",
                        hold.label,
                        grant_level_label(was, t)
                    )
                }
                .into(),
                None => if t.zh {
                    format!("{kind_label}「{}」等待你确认授权后生效。", hold.label)
                } else {
                    format!("{kind_label} \"{}\" awaits your confirmation.", hold.label)
                }
                .into(),
            };
            let ssh_remove_id = (hold.kind == "ssh")
                .then(|| hold.target_id.clone())
                .flatten();
            let bid_rm = bot.id.clone();
            rows = rows.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(detail),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    ("live-bot-hold-confirm", hi),
                                    Some("Tick02Icon"),
                                    t.tr("Confirm", "确认生效"),
                                    true,
                                    t,
                                )
                                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.confirm_live_bot_grant_hold(
                                            bid.clone(),
                                            hid.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when_some(ssh_remove_id, |el, server_id| {
                                el.child(
                                    action_btn(
                                        ("live-bot-hold-remove", hi),
                                        Some("Cancel01Icon"),
                                        t.tr("Remove", "移除授权"),
                                        false,
                                        t,
                                    )
                                    .when(self.live_bots.is_mutating(), |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            let mut patch = Map::new();
                                            patch.insert(
                                                "grantChanges".into(),
                                                json!({ "removeSsh": [server_id] }),
                                            );
                                            this.patch_live_bot(bid_rm.clone(), patch, cx);
                                        },
                                    )),
                                )
                            }),
                    ),
            );
        }

        col()
            .w_full()
            .p(px(14.0))
            .gap(px(8.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(t.c("warning"))
            .bg(t.c("warning-tint"))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("Shield01Icon", 15.0, t.c("warning")))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(
                                t.tr("Authorizations awaiting confirmation", "待确认的授权升级"),
                            ),
                    ),
            )
            .child(rows)
    }

    fn render_overview_agent_and_permissions_card(
        &self,
        bot: &LiveBot,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let usable_agents: Vec<(String, String)> = self
            .live
            .as_ref()
            .map(|l| {
                l.agents()
                    .iter()
                    .filter(|a| {
                        a.id != "fake-agent"
                            && (a.id == bot.agent_id
                                || matches!(
                                    a.state,
                                    Availability::Available | Availability::Unchecked
                                ))
                    })
                    .map(|a| (a.id.clone(), a.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let mut agent_row = row().flex_wrap().gap(px(6.0));
        for (ai, (ag_id, ag_name)) in usable_agents.into_iter().enumerate() {
            let active = bot.agent_id == ag_id;
            let mark = host_live::mark(&ag_id);
            let bid = bot.id.clone();
            let next_ag = ag_id.clone();
            agent_row = agent_row.child(
                row()
                    .id(("live-bot-ov-agent", ai))
                    .h(px(28.0))
                    .px(px(9.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if active {
                        t.c("border-strong")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if active {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-app")
                    })
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            return;
                        }
                        let mut patch = Map::new();
                        patch.insert("agentId".into(), json!(next_ag));
                        this.patch_live_bot(bid.clone(), patch, cx);
                    }))
                    .child(icon(mark, 13.0, agent_mark_color(mark, t)))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(ag_name),
                    ),
            );
        }

        let opts = self.live_bots.agent_options_for(&bot.agent_id);
        let mut model_row = row().flex_wrap().gap(px(6.0));
        {
            let bid = bot.id.clone();
            let active = bot.model.is_none();
            model_row = model_row.child(
                chip_btn(
                    "live-bot-ov-model-def",
                    t.tr("Agent default", "跟随智能体默认"),
                    active,
                    t,
                )
                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if active {
                        return;
                    }
                    let mut patch = Map::new();
                    patch.insert("model".into(), Value::Null);
                    patch.insert("effort".into(), Value::Null);
                    this.patch_live_bot(bid.clone(), patch, cx);
                })),
            );
        }
        if let Some(entry) = opts {
            for (mi, choice) in entry.models.iter().take(16).enumerate() {
                let active = bot.model.as_deref() == Some(choice.value.as_str());
                let bid = bot.id.clone();
                let val = choice.value.clone();
                model_row = model_row.child(
                    chip_btn(("live-bot-ov-model", mi), choice.name.clone(), active, t)
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if active {
                                return;
                            }
                            let mut patch = Map::new();
                            patch.insert("model".into(), json!(val));
                            this.patch_live_bot(bid.clone(), patch, cx);
                        })),
                );
            }
        } else if let Some(m) = bot.model.as_deref() {
            model_row = model_row.child(pill_badge(
                m.to_string(),
                t.c("bg-selected"),
                t.c("text-primary"),
            ));
        }

        let efforts = opts
            .map(|entry| entry.efforts_for(bot.model.as_deref()))
            .unwrap_or(&[]);
        let effort_block = (!efforts.is_empty() || bot.effort.is_some()).then(|| {
            let mut e_row = row().flex_wrap().gap(px(6.0));
            let bid_def = bot.id.clone();
            let def_active = bot.effort.is_none();
            e_row = e_row.child(
                chip_btn(
                    "live-bot-ov-effort-def",
                    t.tr("Default", "默认"),
                    def_active,
                    t,
                )
                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if def_active {
                        return;
                    }
                    let mut patch = Map::new();
                    patch.insert("effort".into(), Value::Null);
                    this.patch_live_bot(bid_def.clone(), patch, cx);
                })),
            );
            for (ei, choice) in efforts.iter().enumerate() {
                let active = bot.effort.as_deref() == Some(choice.value.as_str());
                let bid = bot.id.clone();
                let val = choice.value.clone();
                e_row = e_row.child(
                    chip_btn(("live-bot-ov-effort", ei), choice.name.clone(), active, t)
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if active {
                                return;
                            }
                            let mut patch = Map::new();
                            patch.insert("effort".into(), json!(val));
                            this.patch_live_bot(bid.clone(), patch, cx);
                        })),
                );
            }
            col()
                .gap(px(6.0))
                .child(section_sublabel(t.tr("Reasoning effort", "推理强度"), t))
                .child(e_row)
        });

        let mut perm_row = row().flex_wrap().gap(px(6.0));
        {
            let active = bot.chat_level.is_none();
            let bid = bot.id.clone();
            perm_row = perm_row.child(
                chip_btn(
                    "live-bot-ov-lvl-follow",
                    t.tr("Follow agent default", "跟随智能体默认"),
                    active,
                    t,
                )
                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if active {
                        return;
                    }
                    let mut patch = Map::new();
                    patch.insert("chatLevel".into(), Value::Null);
                    this.patch_live_bot(bid.clone(), patch, cx);
                })),
            );
        }
        for (li, lvl) in BotLevel::ALL.into_iter().enumerate() {
            let active = bot.chat_level.as_deref() == Some(lvl.as_wire());
            let bid = bot.id.clone();
            perm_row = perm_row.child(
                chip_btn(("live-bot-ov-lvl", li), lvl.label(t), active, t)
                    .when(active && lvl == BotLevel::Full, |el| {
                        el.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            return;
                        }
                        let mut patch = Map::new();
                        patch.insert("chatLevel".into(), json!(lvl.as_wire()));
                        this.patch_live_bot(bid.clone(), patch, cx);
                    })),
            );
        }

        surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(card_title(
                t.tr("Agent, Model & Permissions", "智能体、模型与权限"),
                t,
            ))
            .child(
                col()
                    .gap(px(6.0))
                    .child(section_sublabel(t.tr("Agent engine", "默认智能体"), t))
                    .child(agent_row),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(section_sublabel(t.tr("Model", "默认模型"), t))
                    .child(model_row),
            )
            .when_some(effort_block, |el, block| el.child(block))
            .child(
                col()
                    .gap(px(6.0))
                    .child(section_sublabel(
                        t.tr("Default chat permission", "新对话默认权限"),
                        t,
                    ))
                    .child(perm_row),
            )
    }

    fn render_overview_resources_card(
        &self,
        bot: &LiveBot,
        home: &HomeComputerInfo,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let bid_reveal = bot.id.clone();
        let bid_open_space = bot.id.clone();
        let bid_show_work = bot.id.clone();
        let next_show_work = !bot.show_work_in_projects;
        let bid_folder_pick = bot.id.clone();
        let bid_folder_add = bot.id.clone();
        let bid_refresh_res = bot.id.clone();

        // Whole-computer grants (home computer + paired remote computers)
        let mut computers_list = col().gap(px(6.0));
        let mut computer_targets: Vec<(Option<String>, String, bool)> =
            vec![(None, home.name.clone(), home.online)];
        for target in &self.live_bots.resources_targets {
            if let Some(hid) = &target.host_id
                && !computer_targets
                    .iter()
                    .any(|(h, _, _)| h.as_deref() == Some(hid.as_str()))
            {
                computer_targets.push((Some(hid.clone()), target.name.clone(), target.online));
            }
        }
        for g in &bot.computer_grants {
            if let Some(hid) = &g.host_id
                && !computer_targets
                    .iter()
                    .any(|(h, _, _)| h.as_deref() == Some(hid.as_str()))
            {
                let lbl = if g.host_name.is_empty() {
                    hid.clone()
                } else {
                    g.host_name.clone()
                };
                computer_targets.push((Some(hid.clone()), lbl, false));
            }
        }
        for (ti, (hid, hname, online)) in computer_targets.iter().enumerate() {
            let current_lvl = bot
                .computer_grants
                .iter()
                .find(|g| g.host_id == *hid)
                .map(|g| g.level.as_str())
                .or_else(|| {
                    if hid.is_none() {
                        bot.computer_grant_level.as_deref()
                    } else {
                        None
                    }
                });
            let mut lvl_row = row().flex_wrap().gap(px(4.0));
            {
                let off = current_lvl.is_none();
                let bid = bot.id.clone();
                let rm_hid = hid.clone();
                lvl_row = lvl_row.child(
                    chip_btn(("live-bot-ov-comp-off", ti), t.tr("Off", "未授权"), off, t)
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if off {
                                return;
                            }
                            let mut patch = Map::new();
                            patch.insert(
                                "grantChanges".into(),
                                json!({ "removeComputers": [rm_hid] }),
                            );
                            this.patch_live_bot(bid.clone(), patch, cx);
                        })),
                );
            }
            for (ci, lvl) in BotLevel::ALL.into_iter().enumerate() {
                let active = current_lvl == Some(lvl.as_wire());
                let bid = bot.id.clone();
                let set_hid = hid.clone();
                let set_hname = hname.clone();
                lvl_row = lvl_row.child(
                    chip_btn(
                        ("live-bot-ov-comp", ti * 4 + ci),
                        lvl.short_label(t),
                        active,
                        t,
                    )
                    .when(active && lvl == BotLevel::Full, |el| {
                        el.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            return;
                        }
                        let mut patch = Map::new();
                        patch.insert(
                            "grantChanges".into(),
                            json!({
                                "setComputers": [{
                                    "hostId": set_hid,
                                    "hostName": set_hname,
                                    "level": lvl.as_wire(),
                                }]
                            }),
                        );
                        this.patch_live_bot(bid.clone(), patch, cx);
                    })),
                );
            }
            computers_list = computers_list.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("ComputerIcon", 13.5, t.c("icon-default")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(hname.clone()),
                            )
                            .when(hid.is_some(), |el| {
                                el.child(pill_badge(
                                    if *online {
                                        t.tr("Online", "在线")
                                    } else {
                                        t.tr("Offline", "离线")
                                    },
                                    if *online {
                                        t.c("success-tint")
                                    } else {
                                        t.c("bg-subtle")
                                    },
                                    if *online {
                                        t.c("success")
                                    } else {
                                        t.c("text-tertiary")
                                    },
                                ))
                            }),
                    )
                    .child(lvl_row),
            );
        }

        // Project grants list (local + remote) with inline 4-level selector + remove
        let mut grants_list = col().gap(px(6.0));
        if bot.project_grants.is_empty() {
            grants_list = grants_list.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No projects authorized yet.", "尚未单独授权项目。")),
            );
        } else {
            for (gi, grant) in bot.project_grants.iter().enumerate() {
                let path_rm = grant.path.clone();
                let host_rm = grant.host_id.clone();
                let bid_rm = bot.id.clone();
                let host_tag: Option<SharedString> = grant.host_id.as_ref().map(|hid| {
                    if !grant.host_name.is_empty() {
                        grant.host_name.clone().into()
                    } else {
                        hid.clone().into()
                    }
                });
                let mut level_btns = row().flex_wrap().gap(px(4.0));
                for (li, lvl) in BotLevel::ALL.into_iter().enumerate() {
                    let active = grant.level == lvl.as_wire();
                    let bid_l = bot.id.clone();
                    let path_l = grant.path.clone();
                    let host_l = grant.host_id.clone();
                    let hname_l = grant.host_name.clone();
                    let name_l = grant.name.clone();
                    level_btns = level_btns.child(
                        chip_btn(
                            ("live-bot-ov-proj-lvl", gi * 4 + li),
                            lvl.short_label(t),
                            active,
                            t,
                        )
                        .when(active && lvl == BotLevel::Full, |el| {
                            el.border_color(t.c("warning")).text_color(t.c("warning"))
                        })
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if active {
                                return;
                            }
                            let mut entry = Map::new();
                            entry.insert("path".into(), json!(path_l));
                            entry.insert("level".into(), json!(lvl.as_wire()));
                            if let Some(hid) = &host_l {
                                entry.insert("hostId".into(), json!(hid));
                                if !hname_l.is_empty() {
                                    entry.insert("hostName".into(), json!(hname_l));
                                }
                                entry.insert("name".into(), json!(name_l));
                            }
                            let mut patch = Map::new();
                            patch.insert(
                                "grantChanges".into(),
                                json!({ "set": [Value::Object(entry)] }),
                            );
                            this.patch_live_bot(bid_l.clone(), patch, cx);
                        })),
                    );
                }
                grants_list = grants_list.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .gap(px(7.0))
                                .min_w_0()
                                .child(icon("FolderMark", 14.0, t.c("icon-default")))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(grant.name.clone()),
                                )
                                .when_some(host_tag, |el, htag| {
                                    el.child(pill_badge(htag, t.c("info-tint"), t.c("info")))
                                }),
                        )
                        .child(
                            row().flex_wrap().gap(px(6.0)).child(level_btns).child(
                                action_btn(
                                    ("live-bot-ov-proj-rm", gi),
                                    Some("Cancel01Icon"),
                                    t.tr("Remove", "移除"),
                                    false,
                                    t,
                                )
                                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let rm_item = match &host_rm {
                                            Some(hid) => json!({ "hostId": hid, "path": path_rm }),
                                            None => json!(path_rm),
                                        };
                                        let mut patch = Map::new();
                                        patch.insert(
                                            "grantChanges".into(),
                                            json!({ "remove": [rm_item] }),
                                        );
                                        this.patch_live_bot(bid_rm.clone(), patch, cx);
                                    },
                                )),
                            ),
                        ),
                );
            }
        }

        // Unassigned local + paired remote projects picker
        let mut addable_projects: Vec<(Option<String>, String, String, String)> = Vec::new();
        if let Some(live) = self.live.as_ref() {
            for p in live.projects.iter().filter(|p| !p.missing) {
                if !bot
                    .project_grants
                    .iter()
                    .any(|g| g.host_id.is_none() && g.path == p.path)
                {
                    addable_projects.push((
                        None,
                        home.name.clone(),
                        p.path.clone(),
                        p.name.clone(),
                    ));
                }
            }
        }
        for target in &self.live_bots.resources_targets {
            if target.host_id.is_none() {
                continue;
            }
            for p in &target.projects {
                if !bot
                    .project_grants
                    .iter()
                    .any(|g| g.host_id == target.host_id && g.path == p.path)
                {
                    addable_projects.push((
                        target.host_id.clone(),
                        target.name.clone(),
                        p.path.clone(),
                        p.name.clone(),
                    ));
                }
            }
        }

        let add_project_picker =
            (self.live_bots.overview_add_project_open && !addable_projects.is_empty()).then(|| {
                let mut chips = row().flex_wrap().gap(px(6.0));
                for (pi, (hid, hname, path, name)) in addable_projects.iter().enumerate() {
                    let bid = bot.id.clone();
                    let p_add = path.clone();
                    let h_add = hid.clone();
                    let hn_add = hname.clone();
                    let n_add = name.clone();
                    let btn_label: SharedString = if hid.is_some() {
                        format!("{name} · {hname}").into()
                    } else {
                        name.clone().into()
                    };
                    chips = chips.child(
                        action_btn(
                            ("live-bot-ov-add-proj", pi),
                            Some("Add01Icon"),
                            btn_label,
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut entry = Map::new();
                            entry.insert("path".into(), json!(p_add));
                            entry.insert("level".into(), json!("read"));
                            if let Some(h) = &h_add {
                                entry.insert("hostId".into(), json!(h));
                                entry.insert("hostName".into(), json!(hn_add));
                                entry.insert("name".into(), json!(n_add));
                            }
                            let mut patch = Map::new();
                            patch.insert(
                                "grantChanges".into(),
                                json!({ "set": [Value::Object(entry)] }),
                            );
                            this.patch_live_bot(bid.clone(), patch, cx);
                        })),
                    );
                }
                col()
                    .p(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Click a local or remote project to grant Read access (adjustable to Full after adding):",
                                "点击本机或远程电脑项目授予只读权限（添加后可自由调至完全访问）：",
                            )),
                    )
                    .child(chips)
            });

        // Extra folders (local + remote)
        let mut folders_list = col().gap(px(6.0));
        for (fi, folder) in bot.folder_grants.iter().enumerate() {
            let path_rm = folder.path.clone();
            let host_rm = folder.host_id.clone();
            let bid_rm = bot.id.clone();
            let host_tag: Option<SharedString> = folder.host_id.as_ref().map(|hid| {
                if !folder.host_name.is_empty() {
                    folder.host_name.clone().into()
                } else {
                    hid.clone().into()
                }
            });
            let mut lvl_btns = row().flex_wrap().gap(px(4.0));
            for (li, lvl) in BotLevel::ALL.into_iter().enumerate() {
                let active = folder.level == lvl.as_wire();
                let bid_l = bot.id.clone();
                let path_l = folder.path.clone();
                let host_l = folder.host_id.clone();
                let hname_l = folder.host_name.clone();
                lvl_btns = lvl_btns.child(
                    chip_btn(
                        ("live-bot-ov-fld-lvl", fi * 4 + li),
                        lvl.short_label(t),
                        active,
                        t,
                    )
                    .when(active && lvl == BotLevel::Full, |el| {
                        el.border_color(t.c("warning")).text_color(t.c("warning"))
                    })
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            return;
                        }
                        let mut entry = Map::new();
                        entry.insert("path".into(), json!(path_l));
                        entry.insert("level".into(), json!(lvl.as_wire()));
                        if let Some(hid) = &host_l {
                            entry.insert("hostId".into(), json!(hid));
                            if !hname_l.is_empty() {
                                entry.insert("hostName".into(), json!(hname_l));
                            }
                        }
                        let mut patch = Map::new();
                        patch.insert(
                            "grantChanges".into(),
                            json!({ "setFolders": [Value::Object(entry)] }),
                        );
                        this.patch_live_bot(bid_l.clone(), patch, cx);
                    })),
                );
            }
            folders_list = folders_list.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(1.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(icon("FolderOpenIcon", 13.5, t.c("icon-default")))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .text_color(t.c("text-primary"))
                                            .child(folder.name.clone()),
                                    )
                                    .child(pill_badge(
                                        t.tr("Folder", "文件夹"),
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    ))
                                    .when_some(host_tag, |el, htag| {
                                        el.child(pill_badge(htag, t.c("info-tint"), t.c("info")))
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(folder.path.clone()),
                            ),
                    )
                    .child(
                        row().flex_wrap().gap(px(6.0)).child(lvl_btns).child(
                            action_btn(
                                ("live-bot-ov-fld-rm", fi),
                                Some("Cancel01Icon"),
                                t.tr("Remove", "移除"),
                                false,
                                t,
                            )
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let rm_item = match &host_rm {
                                        Some(hid) => json!({ "hostId": hid, "path": path_rm }),
                                        None => json!(path_rm),
                                    };
                                    let mut patch = Map::new();
                                    patch.insert(
                                        "grantChanges".into(),
                                        json!({ "removeFolders": [rm_item] }),
                                    );
                                    this.patch_live_bot(bid_rm.clone(), patch, cx);
                                },
                            )),
                        ),
                    ),
            );
        }

        let folder_host_selector = (computer_targets.len() > 1).then(|| {
            let mut hrow = row().flex_wrap().gap(px(5.0));
            for (hi, (hid, hname, _)) in computer_targets.iter().enumerate() {
                let active = self.live_bots.overview_folder_host_id == *hid;
                let set_hid = hid.clone();
                hrow = hrow.child(
                    chip_btn(("live-bot-ov-fld-host", hi), hname.clone(), active, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.live_bots.overview_folder_host_id = set_hid.clone();
                            cx.notify();
                        }),
                    ),
                );
            }
            hrow
        });

        let selected_fld_host = self.live_bots.overview_folder_host_id.clone();
        let selected_fld_hname = selected_fld_host
            .as_deref()
            .and_then(|hid| {
                computer_targets
                    .iter()
                    .find(|(h, _, _)| h.as_deref() == Some(hid))
                    .map(|(_, n, _)| n.clone())
            })
            .unwrap_or_default();

        let mut folder_input_row = row().flex_wrap().gap(px(6.0));
        if selected_fld_host.is_none() && !self.is_remote_workspace() {
            folder_input_row = folder_input_row.child(
                action_btn(
                    "live-bot-ov-pick-folder",
                    Some("FolderOpenIcon"),
                    t.tr("Add local folder…", "选择本机文件夹…"),
                    false,
                    t,
                )
                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_live_bot_extra_folder(Some(bid_folder_pick.clone()), cx);
                })),
            );
        }
        if let Some(fld_inp) = &self.live_bots.folder_path_input {
            folder_input_row = folder_input_row
                .child(
                    row()
                        .flex_1()
                        .min_w(px(180.0))
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(fld_inp)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .px_0()
                                .py_0(),
                        ),
                )
                .child(
                    action_btn(
                        "live-bot-ov-add-folder-path",
                        Some("Add01Icon"),
                        t.tr("Add path", "添加路径"),
                        false,
                        t,
                    )
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_live_bot_folder_path(
                            Some(bid_folder_add.clone()),
                            selected_fld_host.clone(),
                            selected_fld_hname.clone(),
                            window,
                            cx,
                        );
                    })),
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
                    .child(card_title(
                        t.tr("Computers, Projects & Folders", "电脑、项目与目录授权"),
                        t,
                    ))
                    .child(
                        action_btn(
                            "live-bot-ov-refresh-targets",
                            Some("RefreshIcon"),
                            t.tr("Refresh computers", "刷新电脑"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_live_bot_resources(
                                Some(bid_refresh_res.clone()),
                                true,
                                cx,
                            );
                        })),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Bot workspace", "Bot 专属工作区")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(if t.zh {
                                        format!(
                                            "在「{}」上自动创建的专属目录，始终可读写。",
                                            home.name
                                        )
                                    } else {
                                        format!("Always writable by this Bot on {}.", home.name)
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-ov-open-ws-space",
                                    Some("Folder01Icon"),
                                    t.tr("Open Space", "打开空间"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_bot_space_section(
                                            &bid_open_space,
                                            SpaceSection::Files,
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(!self.is_remote_workspace(), |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-ov-reveal-ws",
                                        Some("FolderOpenIcon"),
                                        t.tr("Open folder", "打开目录"),
                                        false,
                                        t,
                                    )
                                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.reveal_live_bot_workspace(bid_reveal.clone(), cx);
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Show project work in sidebar projects",
                                        "在侧栏项目下显示此 Bot 的工作会话",
                                    )),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "When off, work sessions stay inside this Bot's Work list.",
                                        "关闭后，工作会话仅留在本 Bot 的工作列表里。",
                                    )),
                            ),
                    )
                    .child(switch_btn(
                        t,
                        "sw-bot-show-work-in-projects",
                        bot.show_work_in_projects,
                        self.live_bots.is_mutating(),
                        cx,
                        move |this, _, cx| {
                            let mut patch = Map::new();
                            patch.insert("showWorkInProjects".into(), json!(next_show_work));
                            this.patch_live_bot(bid_show_work.clone(), patch, cx);
                        },
                    )),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(section_sublabel(
                        t.tr(
                            "Whole-computer grants (local & remote)",
                            "整机授权（本机与已配对电脑）",
                        ),
                        t,
                    ))
                    .child(computers_list),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(section_sublabel(
                                t.tr("Authorized projects", "已授权项目（本机与远程）"),
                                t,
                            ))
                            .when(!addable_projects.is_empty(), |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-ov-toggle-add-proj",
                                        Some("Add01Icon"),
                                        t.tr("Add project", "添加项目"),
                                        self.live_bots.overview_add_project_open,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.overview_add_project_open =
                                                !this.live_bots.overview_add_project_open;
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .child(grants_list)
                    .when_some(add_project_picker, |el, p| el.child(p)),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(section_sublabel(
                        t.tr(
                            "Extra folders (local or remote path)",
                            "额外授权目录（本机或远程路径）",
                        ),
                        t,
                    ))
                    .child(folders_list)
                    .when_some(folder_host_selector, |el, sel| el.child(sel))
                    .child(folder_input_row),
            )
            .when(bot.other_grant_count > 0, |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!(
                                "另有 {} 项其他主机托管授权已安全保留。",
                                bot.other_grant_count
                            )
                        } else {
                            format!(
                                "+{} other host-managed grants are safely preserved.",
                                bot.other_grant_count
                            )
                        }),
                )
            })
    }

    fn render_overview_ssh_grants_card(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let addable_servers: Vec<_> = self
            .live_bots
            .resources_ssh
            .iter()
            .filter(|s| !bot.ssh_grants.iter().any(|g| g.server_id == s.id))
            .collect();

        let mut list = col().gap(px(6.0));
        if bot.ssh_grants.is_empty() {
            list = list.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No SSH servers granted. Granted servers give this Bot full SSH execution access (matching upstream).",
                        "暂未授权 SSH 服务器。授权后此 Bot 可在该服务器执行 SSH 命令（与上游一致，直接生效）。",
                    )),
            );
        } else {
            for (si, grant) in bot.ssh_grants.iter().enumerate() {
                let server = self
                    .live_bots
                    .resources_ssh
                    .iter()
                    .find(|s| s.id == grant.server_id);
                let display_name = server
                    .map(|s| s.alias.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if grant.name.is_empty() {
                            grant.server_id.clone()
                        } else {
                            grant.name.clone()
                        }
                    });
                let subline: SharedString = match server {
                    Some(s) => format!("{}@{}:{}", s.username, s.host, s.port).into(),
                    None => t
                        .tr(
                            "SSH server (not in local vault)",
                            "SSH 服务器（未在本地库中）",
                        )
                        .into(),
                };
                let is_prod = server.is_some_and(|s| s.tier == "production");
                let bid_rm = bot.id.clone();
                let sid_rm = grant.server_id.clone();

                list = list.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            col()
                                .min_w_0()
                                .gap(px(1.0))
                                .child(
                                    row()
                                        .gap(px(6.0))
                                        .child(icon("ComputerIcon", 13.5, t.c("icon-default")))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .child(display_name),
                                        )
                                        .when(is_prod, |el| {
                                            el.child(pill_badge(
                                                t.tr("Production", "生产环境"),
                                                t.c("danger-tint"),
                                                t.c("danger"),
                                            ))
                                        })
                                        .when(grant.held, |el| {
                                            el.child(pill_badge(
                                                t.tr("Held", "待确认"),
                                                t.c("warning-tint"),
                                                t.c("warning"),
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(subline),
                                ),
                        )
                        .child(
                            action_btn(
                                ("live-bot-ov-ssh-rm", si),
                                Some("Cancel01Icon"),
                                t.tr("Remove", "移除"),
                                false,
                                t,
                            )
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let mut patch = Map::new();
                                    patch.insert(
                                        "grantChanges".into(),
                                        json!({ "removeSsh": [sid_rm] }),
                                    );
                                    this.patch_live_bot(bid_rm.clone(), patch, cx);
                                },
                            )),
                        ),
                );
            }
        }

        let picker =
            (self.live_bots.overview_add_ssh_open && !addable_servers.is_empty()).then(|| {
                let mut chips = row().flex_wrap().gap(px(6.0));
                for (ai, srv) in addable_servers.iter().enumerate() {
                    let bid = bot.id.clone();
                    let sid = srv.id.clone();
                    let alias = srv.alias.clone();
                    let lbl: SharedString = if srv.tier == "production" {
                        format!("{} ({}) · PROD", srv.alias, srv.host).into()
                    } else {
                        format!("{} ({})", srv.alias, srv.host).into()
                    };
                    chips = chips.child(
                        action_btn(
                            ("live-bot-ov-ssh-add", ai),
                            Some("Add01Icon"),
                            lbl,
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut patch = Map::new();
                            patch.insert(
                                "grantChanges".into(),
                                json!({
                                    "setSsh": [{
                                        "serverId": sid,
                                        "name": alias,
                                        "level": "exec",
                                    }]
                                }),
                            );
                            this.patch_live_bot(bid.clone(), patch, cx);
                        })),
                    );
                }
                col()
                    .p(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Select a managed SSH server to authorize:",
                                "选择一台受管 SSH 服务器授权给此 Bot：",
                            )),
                    )
                    .child(chips)
            });

        surface_card(t)
            .p(px(16.0))
            .gap(px(10.0))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(card_title(t.tr("SSH Servers", "SSH 服务器授权"), t))
                    .when(!addable_servers.is_empty(), |el| {
                        el.child(
                            action_btn(
                                "live-bot-ov-toggle-add-ssh",
                                Some("Add01Icon"),
                                t.tr("Add SSH server", "添加 SSH 服务器"),
                                self.live_bots.overview_add_ssh_open,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.overview_add_ssh_open =
                                    !this.live_bots.overview_add_ssh_open;
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(list)
            .when_some(picker, |el, p| el.child(p))
    }

    fn render_overview_mcp_grants_card(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let bid_manual = bot.id.clone();

        let mut list = col().gap(px(6.0));
        if bot.mcp_tool_grants.is_empty() {
            list = list.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No persistent MCP tool grants. Each grant authorizes one concrete server + tool pair (never wildcards).",
                        "暂无持久化 MCP 工具授权。每条授权仅针对具体的服务器 + 工具名（不支持通配符）。",
                    )),
            );
        } else {
            for (mi, grant) in bot.mcp_tool_grants.iter().enumerate() {
                let bid_rm = bot.id.clone();
                let srv_rm = grant.server.clone();
                let tool_rm = grant.tool.clone();
                list = list.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(icon("PlugSocketIcon", 13.0, t.c("icon-default")))
                                .child(pill_badge(
                                    grant.server.clone(),
                                    t.c("bg-subtle"),
                                    t.c("text-secondary"),
                                ))
                                .child(
                                    div()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .child(grant.tool.clone()),
                                ),
                        )
                        .child(
                            action_btn(
                                ("live-bot-ov-mcp-rm", mi),
                                Some("Cancel01Icon"),
                                t.tr("Remove", "移除"),
                                false,
                                t,
                            )
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let mut patch = Map::new();
                                    patch.insert(
                                    "grantChanges".into(),
                                    json!({
                                        "removeMcpTools": [{ "server": srv_rm, "tool": tool_rm }]
                                    }),
                                );
                                    this.patch_live_bot(bid_rm.clone(), patch, cx);
                                },
                            )),
                        ),
                );
            }
        }

        let picker = self.live_bots.overview_add_mcp_open.then(|| {
            let mut box_col = col()
                .p(px(10.0))
                .gap(px(8.0))
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"));

            if !self.live_bots.resources_mcp.is_empty() {
                for (si, srv) in self.live_bots.resources_mcp.iter().enumerate() {
                    let ungranted: Vec<_> = srv
                        .tools
                        .iter()
                        .filter(|tool| {
                            !bot.mcp_tool_grants
                                .iter()
                                .any(|g| g.server == srv.server && g.tool == tool.name)
                        })
                        .take(18)
                        .collect();
                    if ungranted.is_empty() {
                        continue;
                    }
                    let mut tool_chips = row().flex_wrap().gap(px(5.0));
                    for (ti, tool) in ungranted.into_iter().enumerate() {
                        let bid = bot.id.clone();
                        let sname = srv.server.clone();
                        let tname = tool.name.clone();
                        tool_chips = tool_chips.child(
                            chip_btn(
                                ("live-bot-ov-mcp-pick", si * 32 + ti),
                                tool.name.clone(),
                                false,
                                t,
                            )
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let mut patch = Map::new();
                                    patch.insert(
                                        "grantChanges".into(),
                                        json!({
                                            "setMcpTools": [{ "server": sname, "tool": tname }]
                                        }),
                                    );
                                    this.patch_live_bot(bid.clone(), patch, cx);
                                },
                            )),
                        );
                    }
                    box_col = box_col.child(
                        col()
                            .gap(px(4.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(if srv.title.is_empty() {
                                                srv.server.clone()
                                            } else {
                                                format!("{} ({})", srv.title, srv.server)
                                            }),
                                    )
                                    .when(srv.running, |el| {
                                        el.child(pill_badge(
                                            t.tr("Running", "运行中"),
                                            t.c("success-tint"),
                                            t.c("success"),
                                        ))
                                    }),
                            )
                            .child(tool_chips),
                    );
                }
            }

            let mut manual_row = row().flex_wrap().gap(px(6.0));
            if let Some(srv_inp) = &self.live_bots.mcp_server_input {
                manual_row = manual_row.child(
                    row()
                        .w(px(160.0))
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(srv_inp)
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
            if let Some(tool_inp) = &self.live_bots.mcp_tool_input {
                manual_row = manual_row.child(
                    row()
                        .flex_1()
                        .min_w(px(160.0))
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(tool_inp)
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
            manual_row = manual_row.child(
                action_btn(
                    "live-bot-ov-mcp-manual-add",
                    Some("Add01Icon"),
                    t.tr("Authorize tool", "授权工具"),
                    false,
                    t,
                )
                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.submit_live_bot_mcp_grant(Some(bid_manual.clone()), window, cx);
                })),
            );
            box_col.child(manual_row)
        });

        surface_card(t)
            .p(px(16.0))
            .gap(px(10.0))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(card_title(t.tr("MCP Tool Grants", "MCP 工具授权"), t))
                    .child(
                        action_btn(
                            "live-bot-ov-toggle-add-mcp",
                            Some("Add01Icon"),
                            t.tr("Add MCP tool", "添加 MCP 工具"),
                            self.live_bots.overview_add_mcp_open,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.overview_add_mcp_open =
                                !this.live_bots.overview_add_mcp_open;
                            cx.notify();
                        })),
                    ),
            )
            .child(list)
            .when_some(picker, |el, p| el.child(p))
    }

    fn render_overview_limits_card(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(card_title(t.tr("Limits", "运行限额"), t))
                    .child(pill_badge(
                        bot.limits
                            .summary(t)
                            .unwrap_or_else(|| t.tr("Unlimited", "无限制").to_string()),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            )
            .child(self.render_limit_choice_row(
                &bot.id,
                "maxConcurrent",
                t.tr("Max concurrent work sessions", "同时运行上限"),
                bot.limits.max_concurrent,
                &CONCURRENT_CHOICES,
                |n, t| {
                    if t.zh {
                        format!("{n} 个")
                    } else {
                        format!("{n}")
                    }
                },
                cx,
            ))
            .child(self.render_limit_choice_row(
                &bot.id,
                "maxDaily",
                t.tr("Daily unattended runs", "每日无人值守上限"),
                bot.limits.max_daily,
                &DAILY_CHOICES,
                |n, t| {
                    if t.zh {
                        format!("{n} 次")
                    } else {
                        format!("{n}/day")
                    }
                },
                cx,
            ))
            .child(self.render_limit_choice_row(
                &bot.id,
                "timeLimitMinutes",
                t.tr("Time limit per run", "单次运行时长上限"),
                bot.limits.time_limit_minutes,
                &TIME_LIMIT_CHOICES,
                |n, t| {
                    if t.zh {
                        format!("{n} 分钟")
                    } else {
                        format!("{n}m")
                    }
                },
                cx,
            ))
            .child(self.render_limit_choice_row(
                &bot.id,
                "maxUnattendedRounds",
                t.tr("Max unattended rounds", "无人值守来回轮次上限"),
                bot.limits.max_unattended_rounds,
                &UNATTENDED_CHOICES,
                |n, t| {
                    if t.zh {
                        format!("{n} 轮")
                    } else {
                        format!("{n} rounds")
                    }
                },
                cx,
            ))
            .child(self.render_limit_choice_row(
                &bot.id,
                "inactivityLimitMinutes",
                t.tr("Idle / stall timeout", "静默卡顿超时"),
                bot.limits.inactivity_limit_minutes,
                &INACTIVITY_CHOICES,
                |n, t| {
                    if t.zh {
                        format!("{n} 分钟")
                    } else {
                        format!("{n}m")
                    }
                },
                cx,
            ))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_limit_choice_row(
        &self,
        bot_id: &str,
        field_key: &'static str,
        label: &'static str,
        current: Option<u64>,
        choices: &[u64],
        fmt: fn(u64, Theme) -> String,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let bid_unlim = bot_id.to_string();
        let mut chips = row().flex_wrap().gap(px(5.0)).child(
            chip_btn(
                (field_key, 0usize),
                t.tr("Unlimited", "无限制"),
                current.is_none(),
                t,
            )
            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
            .on_click(cx.listener(move |this, _, _, cx| {
                if current.is_none() {
                    return;
                }
                let mut patch = Map::new();
                patch.insert("limits".into(), json!({ field_key: null }));
                this.patch_live_bot(bid_unlim.clone(), patch, cx);
            })),
        );
        for (i, &val) in choices.iter().enumerate() {
            let active = current == Some(val);
            let bid = bot_id.to_string();
            chips = chips.child(
                chip_btn((field_key, i + 1), fmt(val, t), active, t)
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active {
                            return;
                        }
                        let mut patch = Map::new();
                        patch.insert("limits".into(), json!({ field_key: val }));
                        this.patch_live_bot(bid.clone(), patch, cx);
                    })),
            );
        }
        col()
            .gap(px(5.0))
            .child(section_sublabel(label, t))
            .child(chips)
    }

    fn render_overview_collab_card(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let is_private = bot.collab.private;
        let bid_priv = bot.id.clone();
        let bid_acc = bot.id.clone();
        let next_priv = !is_private;
        let next_acc = !bot.collab.accept_handoffs;

        let mut card = surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(card_title(
                t.tr("Other Bots & Privacy", "与其他 Bot 协作与隐私"),
                t,
            ))
            .child(
                row()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Private Bot", "仅自己可用（私密模式）")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Hidden from other Bots and pauses group/webhook entries.",
                                        "对其他 Bot 不可见，且暂停外部群聊与 Webhook 触发。",
                                    )),
                            ),
                    )
                    .child(switch_btn(
                        t,
                        "sw-bot-collab-private",
                        is_private,
                        self.live_bots.is_mutating(),
                        cx,
                        move |this, _, cx| {
                            let mut patch = Map::new();
                            patch.insert("collab".into(), json!({ "private": next_priv }));
                            this.patch_live_bot(bid_priv.clone(), patch, cx);
                        },
                    )),
            );

        if is_private {
            let other_bots: Vec<&LiveBot> = self
                .live_bots
                .bots
                .iter()
                .filter(|b| b.id != bot.id)
                .collect();
            let exceptions: Vec<&LiveBot> = bot
                .collab
                .exceptions
                .iter()
                .filter_map(|id| other_bots.iter().copied().find(|b| &b.id == id))
                .collect();
            let addable: Vec<&LiveBot> = other_bots
                .iter()
                .copied()
                .filter(|b| !bot.collab.exceptions.contains(&b.id))
                .collect();

            let mut ex_row = row().flex_wrap().gap(px(6.0));
            for (ei, other) in exceptions.iter().enumerate() {
                let bid = bot.id.clone();
                let next_ex: Vec<String> = bot
                    .collab
                    .exceptions
                    .iter()
                    .filter(|id| *id != &other.id)
                    .cloned()
                    .collect();
                ex_row = ex_row.child(
                    action_btn(
                        ("live-bot-ov-ex-rm", ei),
                        Some("Cancel01Icon"),
                        other.name.clone(),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut patch = Map::new();
                        patch.insert("collab".into(), json!({ "exceptions": next_ex }));
                        this.patch_live_bot(bid.clone(), patch, cx);
                    })),
                );
            }
            if !addable.is_empty() {
                ex_row = ex_row.child(
                    action_btn(
                        "live-bot-ov-ex-toggle",
                        Some("Add01Icon"),
                        t.tr("Add exception", "添加例外 Bot"),
                        self.live_bots.overview_add_exception_open,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.overview_add_exception_open =
                            !this.live_bots.overview_add_exception_open;
                        cx.notify();
                    })),
                );
            }

            let add_ex_picker = (self.live_bots.overview_add_exception_open && !addable.is_empty())
                .then(|| {
                    let mut list = row().flex_wrap().gap(px(6.0));
                    for (ai, other) in addable.iter().enumerate() {
                        let bid = bot.id.clone();
                        let mut next_ex = bot.collab.exceptions.clone();
                        next_ex.push(other.id.clone());
                        list = list.child(
                            chip_btn(("live-bot-ov-ex-add", ai), other.name.clone(), false, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let mut patch = Map::new();
                                    patch.insert("collab".into(), json!({ "exceptions": next_ex }));
                                    this.patch_live_bot(bid.clone(), patch, cx);
                                })),
                        );
                    }
                    list
                });

            card = card.child(
                col()
                    .gap(px(6.0))
                    .child(section_sublabel(
                        t.tr("Bots still allowed to hand off work", "例外允许交接的 Bot"),
                        t,
                    ))
                    .child(ex_row)
                    .when_some(add_ex_picker, |el, p| el.child(p)),
            );
        } else {
            card = card.child(
                row()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Accept handoffs from other Bots", "接受其他 Bot 交接")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Allow other Bots on this computer to delegate work to this Bot.",
                                        "允许本机其他 Bot 把工作转交给它。",
                                    )),
                            ),
                    )
                    .child(switch_btn(
                        t,
                        "sw-bot-collab-accept",
                        bot.collab.accept_handoffs,
                        self.live_bots.is_mutating(),
                        cx,
                        move |this, _, cx| {
                            let mut patch = Map::new();
                            patch.insert("collab".into(), json!({ "acceptHandoffs": next_acc }));
                            this.patch_live_bot(bid_acc.clone(), patch, cx);
                        },
                    )),
            );
        }

        let recent_handoffs: Vec<_> = bot
            .handoffs
            .iter()
            .filter(|h| h.from_bot_id.as_deref() == Some(bot.id.as_str()) || h.to_bot_id == bot.id)
            .take(6)
            .collect();
        if !recent_handoffs.is_empty() {
            let mut h_col = col().gap(px(6.0)).child(section_sublabel(
                t.tr("Recent Bot handoffs", "近期 Bot 协作交接"),
                t,
            ));
            for h in recent_handoffs {
                let from_name = h
                    .from_bot_id
                    .as_deref()
                    .and_then(|id| self.live_bots.bots.iter().find(|b| b.id == id))
                    .map(|b| b.name.as_str())
                    .unwrap_or_else(|| t.tr("Another Bot", "其他 Bot"));
                let to_name = self
                    .live_bots
                    .bots
                    .iter()
                    .find(|b| b.id == h.to_bot_id)
                    .map(|b| b.name.as_str())
                    .unwrap_or_else(|| t.tr("Another Bot", "其他 Bot"));
                let (st_bg, st_fg, st_lbl) = match h.status.as_str() {
                    "running" => (t.c("info-tint"), t.c("info"), t.tr("Running", "进行中")),
                    "completed" => (
                        t.c("success-tint"),
                        t.c("success"),
                        t.tr("Completed", "已完成"),
                    ),
                    _ => (t.c("danger-tint"), t.c("danger"), t.tr("Failed", "失败")),
                };
                h_col = h_col.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(format!("{from_name} → {to_name}")),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(h.title.clone()),
                                ),
                        )
                        .child(pill_badge(st_lbl, st_bg, st_fg)),
                );
            }
            card = card.child(h_col);
        }

        card
    }

    fn render_overview_notifications_card(
        &self,
        bot: &LiveBot,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let items: [(&'static str, &'static str, &'static str, bool); 3] = [
            (
                "waiting",
                t.tr("Waiting for your approval", "等待你审批或确认"),
                t.tr(
                    "Notify when this Bot pauses for your decision.",
                    "需要你拍板或授权时提醒。",
                ),
                bot.notify.waiting,
            ),
            (
                "done",
                t.tr("Work completed", "工作完成"),
                t.tr(
                    "Notify when dispatched work finishes.",
                    "派发的工作完成时提醒。",
                ),
                bot.notify.done,
            ),
            (
                "failed",
                t.tr("Work failed", "工作未完成或出错"),
                t.tr(
                    "Notify when a work run fails or times out.",
                    "任务失败或超时时提醒。",
                ),
                bot.notify.failed,
            ),
        ];

        let mut card = surface_card(t)
            .p(px(16.0))
            .gap(px(10.0))
            .child(card_title(t.tr("Notifications", "通知提醒"), t));

        for (i, (key, title, hint, checked)) in items.into_iter().enumerate() {
            let bid = bot.id.clone();
            let next_val = !checked;
            card = card.child(
                row()
                    .justify_between()
                    .gap(px(10.0))
                    .py(px(4.0))
                    .when(i > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(hint),
                            ),
                    )
                    .child(switch_btn(
                        t,
                        ("sw-bot-notify", i),
                        checked,
                        self.live_bots.is_mutating(),
                        cx,
                        move |this, _, cx| {
                            let mut patch = Map::new();
                            patch.insert("notify".into(), json!({ key: next_val }));
                            this.patch_live_bot(bid.clone(), patch, cx);
                        },
                    )),
            );
        }

        card
    }

    fn render_overview_channels_card(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let mut channels_list = col().gap(px(6.0));
        if bot.channels.is_empty() {
            channels_list = channels_list.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No channels configured. Channel credentials, tokens, and pairing codes stay hidden on the host.",
                        "暂无已配置渠道。渠道凭据、令牌和配对码均由主机保管，不会进入桌面界面。",
                    )),
            );
        } else {
            for ch in &bot.channels {
                let (dot_color, badge_bg, badge_fg) = match ch.state.as_str() {
                    "connected" => (t.c("success"), t.c("success-tint"), t.c("success")),
                    "connecting" | "reconnecting" => (t.c("info"), t.c("info-tint"), t.c("info")),
                    "error" => (t.c("danger"), t.c("danger-tint"), t.c("danger")),
                    _ => (
                        t.c("text-tertiary"),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ),
                };
                channels_list = channels_list.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .gap(px(8.0))
                                .min_w_0()
                                .child(status_dot(dot_color, 7.0))
                                .child(pill_badge(
                                    ch.short_label.clone(),
                                    t.c("bg-subtle"),
                                    t.c("text-secondary"),
                                ))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(ch.title.clone()),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .when(!ch.enabled, |el| {
                                    el.child(pill_badge(
                                        t.tr("Disabled", "已停用"),
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    ))
                                })
                                .when(ch.conflict, |el| {
                                    el.child(pill_badge(
                                        t.tr("Conflict", "配置冲突"),
                                        t.c("warning-tint"),
                                        t.c("warning"),
                                    ))
                                })
                                .child(pill_badge(
                                    channel_state_label(&ch.state, t),
                                    badge_bg,
                                    badge_fg,
                                )),
                        ),
                );
            }
        }

        surface_card(t)
            .p(px(16.0))
            .gap(px(8.0))
            .child(card_title(t.tr("Channels & Webhooks", "渠道与 Webhook"), t))
            .child(self.render_bot_channels(bot, channels_list, cx))
    }

    fn render_overview_computer_and_backup_card(
        &self,
        bot: &LiveBot,
        home: &HomeComputerInfo,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let bid_sync_single = bot.id.clone();
        let bid_sync_rep = bot.id.clone();
        let bid_export = bot.id.clone();
        let bid_refresh_homes = bot.id.clone();
        let is_replica = bot.sync_mode == "replica";
        let busy_work = bot.active_count > 0;
        let read_only = self.is_live_bot_home_offline() || bot.relocated_to.is_some();
        let online_homes: Vec<_> = self
            .live_bots
            .resources_targets
            .iter()
            .filter(|h| !h.self_host && h.online && h.host_id.is_some())
            .collect();

        let mut move_row = row().flex_wrap().gap(px(6.0));
        if online_homes.is_empty() {
            move_row = move_row.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No other online paired computers available.",
                        "当前没有其他在线的已配对电脑。",
                    )),
            );
        } else {
            for (hi, host) in online_homes.into_iter().enumerate() {
                let Some(hid) = host.host_id.clone() else {
                    continue;
                };
                let hname = host.name.clone();
                let bid_mv = bot.id.clone();
                let lbl: SharedString = if t.zh {
                    format!("搬到 {}", host.name).into()
                } else {
                    format!("Move to {}", host.name).into()
                };
                let disabled = busy_work || read_only || self.live_bots.is_mutating();
                move_row = move_row.child(
                    action_btn(
                        ("live-bot-ov-move-home", hi),
                        Some("ComputerIcon"),
                        lbl,
                        false,
                        t,
                    )
                    .when(disabled, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !disabled {
                            this.begin_move_home_live_bot(
                                bid_mv.clone(),
                                hid.clone(),
                                hname.clone(),
                                cx,
                            );
                        }
                    })),
                );
            }
        }

        let home_heading: SharedString = if t.zh {
            format!("主电脑：{}", home.name).into()
        } else {
            format!("Home computer: {}", home.name).into()
        };
        let sync_hint: SharedString = if is_replica {
            t.tr(
                "Persona template: creates a local copy on each synced computer.",
                "多机分身模式：在每台已同步电脑上各建一份独立副本。",
            )
            .into()
        } else if t.zh {
            format!(
                "单机常驻模式：只在「{}」保留一份主实例，云同步仅作备份。",
                home.name
            )
            .into()
        } else {
            format!("Single host: one canonical Bot lives on {}.", home.name).into()
        };

        surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(card_title(
                t.tr("Computer & Backup", "归属电脑与备份"),
                t,
            ))
            .child(
                col()
                    .gap(px(6.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-primary"))
                                                    .child(home_heading),
                                            )
                                            .when_some(
                                                platform_label(&home.platform),
                                                |el, plat| {
                                                    el.child(pill_badge(
                                                        plat,
                                                        t.c("bg-subtle"),
                                                        t.c("text-secondary"),
                                                    ))
                                                },
                                            )
                                            .when(!home.online, |el| {
                                                el.child(pill_badge(
                                                    t.tr("Offline", "离线"),
                                                    t.c("warning-tint"),
                                                    t.c("warning"),
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .whitespace_normal()
                                            .text_size(px(11.5))
                                            .text_color(if busy_work {
                                                t.c("warning")
                                            } else {
                                                t.c("text-tertiary")
                                            })
                                            .child(if busy_work {
                                                t.tr(
                                                    "Finish or cancel active work before moving this Bot to another computer.",
                                                    "当前有正在运行的工作，结束或取消后才能迁移主电脑。",
                                                )
                                            } else {
                                                t.tr(
                                                    "Move this Bot's home, ROLE.md, memory, and workspace to another online paired computer.",
                                                    "可将此 Bot 的主实例、职责、记忆与工作区整体迁移至另一台在线配对电脑。",
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                action_btn(
                                    "live-bot-ov-refresh-homes",
                                    Some("RefreshIcon"),
                                    t.tr("Refresh", "刷新"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_live_bot_resources(
                                        Some(bid_refresh_homes.clone()),
                                        true,
                                        cx,
                                    );
                                })),
                            ),
                    )
                    .child(move_row),
            )
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Sync mode", "多机同步方式")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(sync_hint),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                chip_btn(
                                    "live-bot-ov-sync-single",
                                    t.tr("Single computer", "单机常驻"),
                                    !is_replica,
                                    t,
                                )
                                .when(read_only || self.live_bots.is_mutating(), |el| {
                                    el.opacity(0.55)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !is_replica || read_only {
                                        return;
                                    }
                                    let mut patch = Map::new();
                                    patch.insert("syncMode".into(), json!("single_host"));
                                    this.patch_live_bot(bid_sync_single.clone(), patch, cx);
                                })),
                            )
                            .child(
                                chip_btn(
                                    "live-bot-ov-sync-replica",
                                    t.tr("Replica", "多机分身"),
                                    is_replica,
                                    t,
                                )
                                .when(read_only || self.live_bots.is_mutating(), |el| {
                                    el.opacity(0.55)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if is_replica || read_only {
                                        return;
                                    }
                                    let mut patch = Map::new();
                                    patch.insert("syncMode".into(), json!("replica"));
                                    this.patch_live_bot(bid_sync_rep.clone(), patch, cx);
                                })),
                            ),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Backup (.zip)", "备份导出 (.zip)")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Exports definition, ROLE.md, chats, memories, and workspace without secrets. Pause or delete this Bot from the header above.",
                                        "导出配置、ROLE.md、对话、记忆与工作区（不含密钥）。暂停或删除此 Bot 请直接使用顶部操作栏。",
                                    )),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-bot-ov-export",
                            Some("Download04Icon"),
                            t.tr("Export backup (.zip)…", "导出备份 (.zip)…"),
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.export_live_bot(bid_export.clone(), cx);
                        })),
                    ),
            )
    }
}

fn card_title(text: &'static str, t: Theme) -> Div {
    div()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.c("text-primary"))
        .child(text)
}

fn section_sublabel(text: &'static str, t: Theme) -> Div {
    div()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .child(text)
}
