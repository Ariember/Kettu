//! Real local-host Bots workbench rendered in GPUI `--live` mode.
//! Never synthesizes placeholder Bots or falls back to demo state when loading, empty, or failed.
mod chat;
mod chat_cards;
mod form;
mod overview;
mod routines;
pub(crate) mod work;

use gpui::{AnyElement, Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    scroll::ScrollableElement as _,
};

use crate::{
    Workbench,
    bots_live::{
        BotTakeoverConfirm, LiveBot, LiveBotMode, LiveDetailTab, MoveHomeConfirm, MutationKind,
        bot_status_label, bots_error_label, slugify_bot_handle,
    },
    host::live as host_live,
    pages::kit::{
        action_btn, empty_card, kettu_checkbox, pill_badge, seg_btn, seg_track, status_dot,
        surface_card,
    },
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
};

const BOTS_SIDE_PAD: f32 = 20.0;
const SPLIT_MIN_WIDTH: f32 = 860.0;

impl Workbench {
    pub(crate) fn ensure_live_bots_inputs(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let t = self.theme;
        if self.live_bots.name_input.is_none() {
            let name_ent = cx
                .new(|cx| InputState::new(window, cx).placeholder(t.tr("Name it", "给它起个名字")));
            let sub = cx.subscribe_in(
                &name_ent,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        if !this.live_bots.form.handle_touched {
                            let slug = slugify_bot_handle(&state.read(cx).value());
                            if let Some(h_inp) = this.live_bots.handle_input.clone() {
                                h_inp.update(cx, |st, cx| st.set_value(slug, window, cx));
                            }
                        }
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.name_input = Some(name_ent);
        }

        if self.live_bots.handle_input.is_none() {
            let handle_ent = cx
                .new(|cx| InputState::new(window, cx).placeholder(t.tr("bot-handle", "bot-代号")));
            let sub = cx.subscribe_in(
                &handle_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.handle_input = Some(handle_ent);
        }

        if self.live_bots.description_input.is_none() {
            let desc_ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Short summary (optional)", "一句话简介（可选）"))
            });
            let sub = cx.subscribe_in(
                &desc_ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.live_bots.form.description = state.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.description_input = Some(desc_ent);
        }

        if self.live_bots.monogram_input.is_none() {
            let mono_ent =
                cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("1-2 chars", "1-2 字符")));
            let sub = cx.subscribe_in(
                &mono_ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.live_bots.form.monogram_text = state.read(cx).value().to_string();
                        this.live_bots.form.palette_touched = true;
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.monogram_input = Some(mono_ent);
        }

        if self.live_bots.folder_path_input.is_none() {
            let folder_ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Absolute folder path…", "输入本机目录绝对路径…"))
            });
            let sub = cx.subscribe_in(
                &folder_ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        let target = match &this.live_bots.mode {
                            LiveBotMode::Browse => this.live_bots.selected_bot_id.clone(),
                            _ => None,
                        };
                        let host_id = this.live_bots.overview_folder_host_id.clone();
                        let host_name = host_id
                            .as_deref()
                            .and_then(|hid| {
                                this.live_bots
                                    .resources_targets
                                    .iter()
                                    .find(|t| t.host_id.as_deref() == Some(hid))
                                    .map(|t| t.name.clone())
                            })
                            .unwrap_or_default();
                        this.submit_live_bot_folder_path(target, host_id, host_name, window, cx);
                    }
                    _ => {}
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.folder_path_input = Some(folder_ent);
        }

        if self.live_bots.mcp_server_input.is_none() {
            let srv_ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("MCP server (e.g. linear)", "MCP 服务器名（如 linear）"))
            });
            let sub = cx.subscribe_in(
                &srv_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.mcp_server_input = Some(srv_ent);
        }

        if self.live_bots.mcp_tool_input.is_none() {
            let tool_ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Exact tool name (no *)", "具体工具名（不含 *）"))
            });
            let sub = cx.subscribe_in(
                &tool_ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        let target = match &this.live_bots.mode {
                            LiveBotMode::Browse => this.live_bots.selected_bot_id.clone(),
                            _ => None,
                        };
                        this.submit_live_bot_mcp_grant(target, window, cx);
                    }
                    _ => {}
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.mcp_tool_input = Some(tool_ent);
        }

        if self.live_bots.dispatch_title_input.is_none() {
            let title_ent = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t.tr("Work title…", "任务标题…"))
            });
            let sub = cx.subscribe_in(
                &title_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.dispatch_title_input = Some(title_ent);
        }

        if self.live_bots.dispatch_prompt_input.is_none() {
            let prompt_ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 8)
                    .placeholder(t.tr(
                        "What should the Bot do in this project?",
                        "描述要在这个项目里执行的具体任务…",
                    ))
            });
            let sub = cx.subscribe_in(
                &prompt_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.dispatch_prompt_input = Some(prompt_ent);
        }

        if self.live_bots.role_input.is_none() {
            let role_ph = t.tr(
                "For the agents: what it handles, what it leaves alone, and how it hands work back.",
                "写给智能体看：它管什么、不管什么、做完怎么交付。",
            );
            let role_ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(4, 10)
                    .placeholder(role_ph)
            });
            let sub = cx.subscribe_in(
                &role_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.role_input = Some(role_ent);
        }

        if self.live_bots.chat_input.is_none() {
            let chat_ph = t.tr(
                "Give this Bot a job, or ask about its work…",
                "给它交代一件事，或问它手上的活…",
            );
            let chat_ent = cx.new(|cx| InputState::new(window, cx).placeholder(chat_ph));
            let sub = cx.subscribe_in(
                &chat_ent,
                window,
                |this, state, event: &InputEvent, _window, cx| match event {
                    InputEvent::Change => {
                        if !this.live_bots.syncing_chat_input
                            && let Some(key) = this.live_bots.current_chat_draft_key()
                            && this.live_bots.draft_target.as_ref() == Some(&key)
                        {
                            this.live_bots
                                .save_chat_draft(key, state.read(cx).value().to_string());
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.send_live_bot_chat(cx);
                    }
                    _ => {}
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.chat_input = Some(chat_ent);
        }

        if self.live_bots.rename_chat_input.is_none() {
            let rename_ent = cx
                .new(|cx| InputState::new(window, cx).placeholder(t.tr("Chat title", "对话标题")));
            let sub = cx.subscribe_in(
                &rename_ent,
                window,
                |this, state, event: &InputEvent, _window, cx| match event {
                    InputEvent::Change => {
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_rename_live_bot_chat(cx);
                    }
                    _ => {}
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.rename_chat_input = Some(rename_ent);
        }

        if self.live_bots.work_search_input.is_none() {
            let search_ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Search work history…", "搜索工作记录…"))
            });
            let sub = cx.subscribe_in(
                &search_ent,
                window,
                |_this, _state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.work_search_input = Some(search_ent);
        }

        if self.live_bots.routine_name_input.is_none() {
            let ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t.tr("Routine name (optional)", "定时任务名称（可选）"))
            });
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) && !this.live_bots.syncing_routine_inputs
                    {
                        this.live_bots.routine_draft.name = state.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.routine_name_input = Some(ent);
        }

        if self.live_bots.routine_prompt_input.is_none() {
            let ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder(t.tr("What should this Bot do on schedule?", "到点后让它做什么？"))
            });
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) && !this.live_bots.syncing_routine_inputs
                    {
                        this.live_bots.routine_draft.prompt = state.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.routine_prompt_input = Some(ent);
        }

        if self.live_bots.routine_time_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder("09:00"));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) && !this.live_bots.syncing_routine_inputs
                    {
                        this.live_bots.routine_draft.time = state.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.routine_time_input = Some(ent);
        }

        if self.live_bots.routine_date_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD"));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) && !this.live_bots.syncing_routine_inputs
                    {
                        this.live_bots.routine_draft.once_date = state.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.routine_date_input = Some(ent);
        }

        if self.live_bots.routine_cron_input.is_none() {
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder("0 9 * * 1-5"));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) && !this.live_bots.syncing_routine_inputs
                    {
                        this.live_bots.routine_draft.cron_expr = state.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            );
            self.live_bots.subscriptions.push(sub);
            self.live_bots.routine_cron_input = Some(ent);
        }
    }

    pub(super) fn render_live_bots_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_live_bots_loaded(cx);

        let t = self.theme;
        let container_w = (width - SCROLLBAR_WIDTH).max(0.0);
        let narrow = container_w < SPLIT_MIN_WIDTH;
        let pad_x = if container_w < 680.0 {
            14.0
        } else {
            BOTS_SIDE_PAD
        };

        let page = div()
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .pl(px(pad_x))
            .pr(px(pad_x + SCROLLBAR_WIDTH))
            .pb(px(28.0));

        let host_error = self.live.as_ref().and_then(|l| l.error.as_deref());
        let disconnected = self.host.as_ref().is_some_and(|h| h.disconnected());
        let ready = self.services_ready();
        let remote_offline_cached =
            self.is_live_bot_home_offline() && !self.live_bots.bots.is_empty();

        if let Some(reason) = host_error
            && !remote_offline_cached
        {
            let content = col()
                .w_full()
                .max_w(px(1160.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bots_top_bar(false, cx))
                .child(self.render_live_bots_notice_card(
                    t.tr("Local services unavailable", "本机服务不可用"),
                    host_live::label(reason, t),
                    Some(("live-bots-reconnect", t.tr("Reconnect", "重新连接"), true)),
                    cx,
                ));
            return page
                .id("live-bots-host-err")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        if disconnected && !remote_offline_cached {
            let content = col()
                .w_full()
                .max_w(px(1160.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bots_top_bar(false, cx))
                .child(self.render_live_bots_notice_card(
                    t.tr("Host disconnected", "主机已断开"),
                    t.tr(
                        "Reconnect to load Bots and resume conversations.",
                        "请重新连接主机以载入 Bot 并继续对话。",
                    ),
                    Some(("live-bots-reconnect", t.tr("Reconnect", "重新连接"), true)),
                    cx,
                ));
            return page
                .id("live-bots-disconnected")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        if !ready && !remote_offline_cached {
            let content = col()
                .w_full()
                .max_w(px(1160.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bots_top_bar(true, cx))
                .child(render_live_bots_skeleton(t));
            return page
                .id("live-bots-connecting")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        self.ensure_live_bots_inputs(window, cx);
        if ready {
            self.ensure_bot_channels(cx);
        }
        self.sync_live_bot_chat_input(window, cx);
        let loaded = self.live_bots.is_loaded_for(self.active) || remote_offline_cached;

        if !loaded {
            let body = if let Some(code) = self.live_bots.error.as_deref() {
                self.render_live_bots_notice_card(
                    t.tr("Could not load Bots", "无法读取 Bot 列表"),
                    bots_error_label(code, t),
                    Some(("live-bots-retry-init", t.tr("Retry", "重试"), false)),
                    cx,
                )
            } else {
                render_live_bots_skeleton(t)
            };
            let content = col()
                .w_full()
                .max_w(px(1160.0))
                .mx_auto()
                .gap(px(12.0))
                .child(self.render_live_bots_top_bar(self.live_bots.is_loading(), cx))
                .child(body);
            return page
                .id("live-bots-loading")
                .overflow_y_scrollbar()
                .child(content)
                .into_any_element();
        }

        let mut stack = col()
            .w_full()
            .max_w(px(1160.0))
            .mx_auto()
            .gap(px(12.0))
            .child(self.render_live_bots_top_bar(self.live_bots.is_loading(), cx));

        if let Some(code) = self.live_bots.error.as_deref() {
            stack = stack.child(self.render_live_bots_notice_card(
                t.tr("Could not refresh Bots", "未能刷新 Bot 列表"),
                bots_error_label(code, t),
                Some(("live-bots-retry-refresh", t.tr("Retry", "重试"), false)),
                cx,
            ));
        }

        if let Some(code) = self.live_bots.action_error.as_deref() {
            stack = stack.child(self.render_live_bots_action_error(code, cx));
        }

        let idle_bots = self.idle_eligible_live_bots();
        if !idle_bots.is_empty() {
            let idle_ids: Vec<String> = idle_bots.iter().map(|b| b.id.clone()).collect();
            let idle_count = idle_bots.len();
            let review_open = self.live_bots.idle_review_open;
            let msg: SharedString = if t.zh {
                format!("{idle_count} 个 Bot 已超过 30 天未活动且未开启外部入口。").into()
            } else {
                format!("{idle_count} Bot(s) have been idle for 30+ days with no entries on.")
                    .into()
            };
            let mut idle_card = col()
                .w_full()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(icon("Clock01Icon", 14.0, t.c("text-secondary")))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(msg),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        "live-bots-review-idle",
                                        Some("Tick02Icon"),
                                        if review_open {
                                            t.tr("Hide review", "收起整理")
                                        } else {
                                            t.tr("Review", "整理清理")
                                        },
                                        review_open,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.idle_review_open =
                                                !this.live_bots.idle_review_open;
                                            if !this.live_bots.idle_review_open {
                                                this.live_bots.idle_review_selected.clear();
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "live-bots-dismiss-idle",
                                        Some("Cancel01Icon"),
                                        t.tr("Keep all", "全部保留"),
                                        false,
                                        t,
                                    )
                                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.dismiss_idle_live_bots(idle_ids.clone(), cx);
                                        },
                                    )),
                                ),
                        ),
                );
            if review_open {
                let mut rows_col = col().gap(px(6.0));
                let mut selected_ids = Vec::new();
                let mut kept_ids = Vec::new();
                for (ii, ibot) in idle_bots.iter().enumerate() {
                    let checked = self.live_bots.idle_review_selected.contains(&ibot.id);
                    if checked {
                        selected_ids.push(ibot.id.clone());
                    } else {
                        kept_ids.push(ibot.id.clone());
                    }
                    let bid = ibot.id.clone();
                    rows_col = rows_col.child(
                        row()
                            .id(("live-bots-idle-row", ii))
                            .w_full()
                            .px(px(10.0))
                            .py(px(7.0))
                            .gap(px(8.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(if checked {
                                t.c("danger-border")
                            } else {
                                t.c("border-subtle")
                            })
                            .bg(t.c("bg-app"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.live_bots.idle_review_selected.remove(&bid) {
                                    this.live_bots.idle_review_selected.insert(bid.clone());
                                }
                                cx.notify();
                            }))
                            .child(kettu_checkbox(checked, t))
                            .child(self.render_live_bot_avatar_quiet(ibot, 22.0))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(ibot.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("@{}", ibot.handle)),
                                    ),
                            ),
                    );
                }
                let del_count = selected_ids.len();
                let del_label: SharedString = if t.zh {
                    format!("删除所选 ({del_count})").into()
                } else {
                    format!("Delete selected ({del_count})").into()
                };
                idle_card = idle_card
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Tick idle Bots to delete permanently (project work sessions stay). Unticked Bots are dismissed from this reminder.",
                                "勾选要永久删除的闲置 Bot（各项目的工作会话会保留），未勾选的将保留并关闭提醒。",
                            )),
                    )
                    .child(rows_col)
                    .child(
                        row()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                action_btn(
                                    "live-bots-idle-delete-selected",
                                    Some("Delete02Icon"),
                                    del_label,
                                    del_count > 0,
                                    t,
                                )
                                .when(del_count > 0, |el| el.bg(t.c("danger")))
                                .when(del_count == 0 || self.live_bots.is_mutating(), |el| {
                                    el.opacity(0.5)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !selected_ids.is_empty() {
                                        this.start_idle_bots_batch_delete(
                                            selected_ids.clone(),
                                            kept_ids.clone(),
                                            cx,
                                        );
                                    }
                                })),
                            ),
                    );
            }
            stack = stack.child(idle_card);
        }

        let body = if self.live_bots.bots.is_empty() && self.live_bots.mode == LiveBotMode::Browse {
            self.render_live_bots_empty(cx)
        } else if narrow {
            if self.live_bots.mode != LiveBotMode::Browse || self.live_bots.narrow_detail_open {
                self.render_live_bots_right_pane(true, window, cx)
            } else {
                self.render_live_bots_list_pane(cx)
            }
        } else {
            let list_pane = self.render_live_bots_list_pane(cx);
            let right_pane = self.render_live_bots_right_pane(false, window, cx);
            row()
                .items_start()
                .gap(px(14.0))
                .child(div().w(px(300.0)).flex_none().child(list_pane))
                .child(div().flex_1().min_w_0().child(right_pane))
        };

        page.id("live-bots-main-scroll")
            .overflow_y_scrollbar()
            .child(stack.child(body))
            .into_any_element()
    }

    fn render_live_bots_top_bar(&self, loading: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let ready = self.services_ready();
        let count = self.live_bots.bots.len();
        let is_creating = self.live_bots.mode == LiveBotMode::Create;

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
                            .child(t.tr("Bots", "Bots")),
                    )
                    .when(self.live_bots.is_loaded_for(self.active), |el| {
                        el.child(pill_badge(
                            count.to_string(),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        ))
                    })
                    .when(loading, |el| {
                        el.child(pill_badge(
                            t.tr("Loading…", "载入中…"),
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ))
                    }),
            )
            .when(ready, |el| {
                let can_import = self.services_ready();
                el.child(
                    row()
                        .gap(px(8.0))
                        .child(
                            action_btn(
                                "live-bots-refresh",
                                Some("RefreshIcon"),
                                t.tr("Refresh", "刷新"),
                                false,
                                t,
                            )
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.live_bots.is_loading() {
                                    this.refresh_live_bots(cx);
                                }
                            })),
                        )
                        .when(can_import, |r| {
                            r.child(
                                action_btn(
                                    "live-bots-import-btn",
                                    Some("InboxDownloadIcon"),
                                    t.tr("Import Bot…", "导入 Bot…"),
                                    false,
                                    t,
                                )
                                .role(gpui::Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_migration_bot_import_entry(window, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            action_btn(
                                "live-bots-new-btn",
                                Some("Add01Icon"),
                                t.tr("New Bot", "新建 Bot"),
                                !is_creating,
                                t,
                            )
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_live_bot_create(window, cx);
                                },
                            )),
                        ),
                )
            })
    }

    fn render_live_bots_notice_card(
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
                    action_btn(id, Some("RefreshIcon"), label, false, t)
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if reconnect {
                                this.retry_live(this.active, window, cx);
                            } else {
                                this.refresh_live_bots(cx);
                            }
                        })),
                )
            })
    }

    fn render_live_bots_action_error(&self, code: &str, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.0))
                    .child(icon("Alert02Icon", 14.5, t.c("danger")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(t.c("text-primary"))
                            .child(bots_error_label(code, t)),
                    ),
            )
            .child(
                action_btn(
                    "live-bots-dismiss-err",
                    Some("Cancel01Icon"),
                    t.tr("Dismiss", "关闭"),
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_bots.action_error = None;
                    cx.notify();
                })),
            )
    }

    fn render_live_bots_empty(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let can_import = self.services_ready();
        empty_card(
            "Message01Icon",
            t.tr("No Bots on this computer yet", "这台电脑上还没有 Bot"),
            t.tr(
                "Create a persistent Bot with its own role, model, limits and project grants, then chat with it or track its work here.",
                "创建一个常驻 Bot，配置职责、模型、限额与项目授权，随后可在这里与它对话或管理它的工作。",
            ),
            t,
        )
        .child(
            row()
                .mt(px(8.0))
                .gap(px(8.0))
                .flex_wrap()
                .justify_center()
                .child(
                    action_btn(
                        "live-bots-empty-create",
                        Some("Add01Icon"),
                        t.tr("New Bot", "新建 Bot"),
                        true,
                        t,
                    )
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_live_bot_create(window, cx);
                    })),
                )
                .when(can_import, |r| {
                    r.child(
                        action_btn(
                            "live-bots-empty-import",
                            Some("InboxDownloadIcon"),
                            t.tr("Import Bot…", "导入 Bot…"),
                            false,
                            t,
                        )
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_migration_bot_import_entry(window, cx);
                        })),
                    )
                }),
        )
    }

    fn render_live_bots_list_pane(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let selected_id = self.live_bots.selected_bot_id.as_deref();
        let sorted = self.live_bots.sorted_bots();
        let mut list = col().w_full().gap(px(8.0));

        for (i, bot) in sorted.into_iter().enumerate() {
            let selected =
                self.live_bots.mode == LiveBotMode::Browse && selected_id == Some(bot.id.as_str());
            let bot_id = bot.id.clone();
            let mark = host_live::mark(&bot.agent_id);
            let agent_name = self.live_bot_agent_label(&bot.agent_id);
            let engine_label = match bot.model.as_deref() {
                Some(m) => format!("{agent_name} · {m}"),
                None => agent_name,
            };
            let (badge_bg, badge_fg, dot_color) = bot_status_colors(&bot.status, bot.paused, t);

            let mut meta_badges = row().flex_wrap().gap(px(5.0)).child(pill_badge(
                bot_status_label(&bot.status, bot.paused, t),
                badge_bg,
                badge_fg,
            ));
            if bot.needs_you_count > 0 {
                let lbl: SharedString = if t.zh {
                    format!("{} 待处理", bot.needs_you_count).into()
                } else {
                    format!("{} needs you", bot.needs_you_count).into()
                };
                meta_badges = meta_badges.child(pill_badge(lbl, t.c("danger-tint"), t.c("danger")));
            } else if bot.active_count > 0 {
                let lbl: SharedString = if t.zh {
                    format!("{} 进行中", bot.active_count).into()
                } else {
                    format!("{} working", bot.active_count).into()
                };
                meta_badges =
                    meta_badges.child(pill_badge(lbl, t.c("warning-tint"), t.c("warning")));
            }
            if !bot.grant_holds.is_empty() {
                meta_badges = meta_badges.child(pill_badge(
                    t.tr("Confirm grant", "待确认权限"),
                    t.c("warning-tint"),
                    t.c("warning"),
                ));
            }
            if bot.pending_host_count > 0 {
                let lbl: SharedString = if t.zh {
                    format!("{} 离线待办", bot.pending_host_count).into()
                } else {
                    format!("{} offline", bot.pending_host_count).into()
                };
                meta_badges =
                    meta_badges.child(pill_badge(lbl, t.c("bg-subtle"), t.c("text-secondary")));
            }

            list = list.child(
                col()
                    .id(("live-bot-row", i))
                    .role(gpui::Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(11.0))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if selected {
                        t.c("border-strong")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if selected {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-surface")
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_live_bot(bot_id.clone(), window, cx);
                    }))
                    .child(
                        row()
                            .gap(px(10.0))
                            .child(self.render_live_bot_avatar(bot, 36.0))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        row()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("text-primary"))
                                                    .child(bot.name.clone()),
                                            )
                                            .when(bot.collab.private, |el| {
                                                el.child(icon(
                                                    "SquareLock02Icon",
                                                    12.0,
                                                    t.c("text-tertiary"),
                                                ))
                                            })
                                            .when(bot.unread, |el| {
                                                el.child(status_dot(t.c("control-on"), 6.0))
                                            }),
                                    )
                                    .child(
                                        row().gap(px(6.0)).child(status_dot(dot_color, 6.0)).child(
                                            div()
                                                .truncate()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.0))
                                                .text_color(t.c("text-tertiary"))
                                                .child(format!("@{}", bot.handle)),
                                        ),
                                    ),
                            ),
                    )
                    .child(meta_badges)
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(
                                row()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .child(icon(mark, 12.5, agent_mark_color(mark, t)))
                                    .child(div().truncate().child(engine_label)),
                            )
                            .child(if t.zh {
                                format!("今日 {} 件", bot.today_count)
                            } else {
                                format!("{} today", bot.today_count)
                            }),
                    ),
            );
        }

        list
    }

    fn render_live_bots_right_pane(
        &mut self,
        narrow: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        match self.live_bots.mode.clone() {
            LiveBotMode::Create => self.render_live_bot_form(None, narrow, cx),
            LiveBotMode::Edit(bot_id) => self.render_live_bot_form(Some(bot_id), narrow, cx),
            LiveBotMode::Browse => {
                if let Some(bot) = self.live_bots.selected_bot().cloned() {
                    self.render_live_bot_detail(&bot, narrow, window, cx)
                } else {
                    empty_card(
                        "Message01Icon",
                        self.theme.tr("Select a Bot", "选择一个 Bot"),
                        self.theme.tr(
                            "Pick a Bot from the list to inspect its settings, view its work, or start a conversation.",
                            "从左侧选择一个 Bot 查看配置、工作记录或发起对话。",
                        ),
                        self.theme,
                    )
                }
            }
        }
    }

    fn render_live_bot_detail(
        &mut self,
        bot: &LiveBot,
        narrow: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        if matches!(
            self.live_bots.detail_tab,
            LiveDetailTab::Work | LiveDetailTab::Overview
        ) {
            self.ensure_live_bot_work(&bot.id, window, cx);
        }
        let t = self.theme;
        let mark = host_live::mark(&bot.agent_id);
        let agent_name = self.live_bot_agent_label(&bot.agent_id);
        let engine_line: SharedString = match (bot.model.as_deref(), bot.effort.as_deref()) {
            (Some(m), Some(e)) => format!("{agent_name} · {m} ({e})").into(),
            (Some(m), None) => format!("{agent_name} · {m}").into(),
            _ => agent_name.into(),
        };
        let (badge_bg, badge_fg, _) = bot_status_colors(&bot.status, bot.paused, t);
        let pausing = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::SetPaused(id)) if id == &bot.id
        );
        let bot_id_pause = bot.id.clone();
        let bot_id_edit = bot.id.clone();
        let bot_id_del = bot.id.clone();
        let next_paused = !bot.paused;

        let work = (self.live_bots.detail_tab == LiveDetailTab::Work)
            .then(|| self.live_bot_work_view(bot));
        let work_badge_count = work.as_ref().map_or_else(
            || {
                bot.needs_you_count
                    + work::model::running_handoffs(bot)
                    + self
                        .live_bots
                        .requests
                        .iter()
                        .filter(|r| {
                            r.bot_id == bot.id
                                && !r.archived
                                && r.is_active()
                                && r.status != "waiting_user"
                        })
                        .count()
            },
            |v| v.badge,
        );
        let settings_badge_count = bot.grant_holds.len() + bot.grant_asks.len();

        let header = surface_card(t)
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        row()
                            .gap(px(10.0))
                            .min_w_0()
                            .when(narrow, |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-back-list",
                                        Some("ArrowLeft01Icon"),
                                        t.tr("Bots", "列表"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.narrow_detail_open = false;
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .child(self.render_live_bot_avatar(bot, 44.0))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(3.0))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .font_family("Manrope")
                                                    .text_size(px(17.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(t.c("text-primary"))
                                                    .child(bot.name.clone()),
                                            )
                                            .child(pill_badge(
                                                bot_status_label(&bot.status, bot.paused, t),
                                                badge_bg,
                                                badge_fg,
                                            ))
                                            .when(bot.collab.private, |el| {
                                                el.child(pill_badge(
                                                    t.tr("Private", "仅自己可用"),
                                                    t.c("bg-subtle"),
                                                    t.c("text-secondary"),
                                                ))
                                            })
                                            .when(self.live_bots.is_detail_loading(), |el| {
                                                el.child(pill_badge(
                                                    t.tr("Syncing…", "同步中…"),
                                                    t.c("bg-subtle"),
                                                    t.c("text-tertiary"),
                                                ))
                                            }),
                                    )
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap(px(8.0))
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-secondary"))
                                            .child(
                                                div()
                                                    .font_family("JetBrains Mono")
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(format!("@{}", bot.handle)),
                                            )
                                            .child(
                                                row()
                                                    .gap(px(4.0))
                                                    .child(icon(
                                                        mark,
                                                        13.0,
                                                        agent_mark_color(mark, t),
                                                    ))
                                                    .child(engine_line),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-bot-toggle-pause",
                                    Some(if bot.paused { "PlayIcon" } else { "PauseIcon" }),
                                    if pausing {
                                        t.tr("Saving…", "处理中…")
                                    } else if bot.paused {
                                        t.tr("Resume", "恢复")
                                    } else {
                                        t.tr("Pause", "暂停")
                                    },
                                    bot.paused,
                                    t,
                                )
                                .role(gpui::Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                                .when(pausing || self.live_bots.is_mutating(), |el| {
                                    el.opacity(0.55)
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.toggle_live_bot_paused(
                                            bot_id_pause.clone(),
                                            next_paused,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-edit-btn",
                                    Some("PencilEdit02Icon"),
                                    t.tr("Edit", "编辑"),
                                    false,
                                    t,
                                )
                                .role(gpui::Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_live_bot_edit(&bot_id_edit, window, cx);
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-delete-trigger",
                                    Some("Delete02Icon"),
                                    t.tr("Delete", "删除"),
                                    false,
                                    t,
                                )
                                .role(gpui::Role::Button)
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                                .text_color(t.c("danger"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.begin_delete_live_bot(bot_id_del.clone(), cx);
                                    },
                                )),
                            ),
                    ),
            )
            .when(!bot.description.is_empty(), |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(bot.description.clone()),
                )
            })
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        seg_track(t)
                            .child(
                                seg_btn(
                                    "live-bot-tab-chat",
                                    t.tr("Chat", "会话"),
                                    None,
                                    self.live_bots.detail_tab == LiveDetailTab::Chat,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if matches!(
                                            this.live_bots.detail_tab,
                                            LiveDetailTab::Overview | LiveDetailTab::Work
                                        ) {
                                            this.close_bot_channels(cx);
                                        }
                                        this.live_bots.detail_tab = LiveDetailTab::Chat;
                                        this.live_bots.inspect_work_session_id = None;
                                        this.live_bots.clear_history_view();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                seg_btn(
                                    "live-bot-tab-work",
                                    t.tr("Work", "工作"),
                                    (work_badge_count > 0).then_some(work_badge_count),
                                    self.live_bots.detail_tab == LiveDetailTab::Work,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.detail_tab = LiveDetailTab::Work;
                                        this.live_bots.renaming_chat = None;
                                        this.live_bots.clear_history_view();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                seg_btn(
                                    "live-bot-tab-space",
                                    t.tr("Space", "空间"),
                                    None,
                                    self.live_bots.detail_tab == LiveDetailTab::Space,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if matches!(
                                            this.live_bots.detail_tab,
                                            LiveDetailTab::Overview | LiveDetailTab::Work
                                        ) {
                                            this.close_bot_channels(cx);
                                        }
                                        this.live_bots.detail_tab = LiveDetailTab::Space;
                                        this.live_bots.renaming_chat = None;
                                        this.live_bots.clear_history_view();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                seg_btn(
                                    "live-bot-tab-overview",
                                    t.tr("Settings", "设置"),
                                    (settings_badge_count > 0).then_some(settings_badge_count),
                                    self.live_bots.detail_tab == LiveDetailTab::Overview,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.detail_tab = LiveDetailTab::Overview;
                                        this.live_bots.renaming_chat = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(pill_badge(
                                {
                                    let grant_total = bot.project_grants.len()
                                        + bot.folder_grants.len()
                                        + bot.computer_grants.len()
                                        + bot.ssh_grants.len()
                                        + bot.mcp_tool_grants.len();
                                    if t.zh {
                                        format!("{grant_total} 项资源授权")
                                    } else {
                                        format!("{grant_total} grants")
                                    }
                                },
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                            .child(pill_badge(
                                if t.zh {
                                    format!("{} 条记忆", bot.memory_count)
                                } else {
                                    format!("{} memories", bot.memory_count)
                                },
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            )),
                    ),
            );

        let delete_confirm_card = self
            .live_bots
            .confirm_delete_bot
            .as_ref()
            .filter(|c| c.bot_id == bot.id)
            .map(|confirm| self.render_delete_bot_confirm(bot, confirm.keep_sessions, cx));

        let move_home_confirm_card = self
            .live_bots
            .confirm_move_home
            .as_ref()
            .filter(|c| c.bot_id == bot.id)
            .cloned()
            .map(|confirm| self.render_move_home_confirm(bot, &confirm, cx));

        let takeover_confirm_card = self
            .live_bots
            .confirm_takeover_bot
            .as_ref()
            .filter(|c| c.bot_id == bot.id)
            .cloned()
            .map(|confirm| self.render_takeover_bot_confirm(bot, &confirm, cx));

        let is_remote_offline = self.is_live_bot_home_offline();
        let offline_banner = is_remote_offline.then(|| {
            let host_name = t.tr("the remote computer", "远端电脑").to_owned();
            let bid_take = bot.id.clone();
            let hname_take = host_name.clone();
            let msg: SharedString = if t.zh {
                format!(
                    "此 Bot 所属的远端电脑已离线，暂不接收新工作。你可以在本机接管「{}」，或尝试重新连接。",
                    bot.name
                )
                .into()
            } else {
                format!(
                    "This Bot's home computer is offline and taking no new work. Take over \"{}\" on this computer, or reconnect.",
                    bot.name
                )
                .into()
            };
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("warning"))
                .bg(t.c("warning-tint"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.0))
                        .child(icon("Alert02Icon", 14.5, t.c("warning")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(msg),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            action_btn(
                                "live-bot-banner-takeover",
                                Some("ComputerIcon"),
                                t.tr("Take over here", "在本机接管"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.begin_takeover_live_bot(
                                    bid_take.clone(),
                                    hname_take.clone(),
                                    cx,
                                );
                            })),
                        )
                        .child(
                            action_btn(
                                "live-bot-banner-reconnect",
                                Some("RefreshIcon"),
                                t.tr("Reconnect", "重新连接"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reconnect_remote_workspace(window, cx);
                            })),
                        ),
                )
        });

        let relocated_banner = (!is_remote_offline)
            .then_some(bot.relocated_to.as_ref())
            .flatten()
            .map(|rel| {
            let dest = rel
                .host_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(rel.host_id.as_deref())
                .unwrap_or_else(|| t.tr("This computer", "这台电脑"));
            let msg: SharedString = if t.zh {
                format!(
                    "此 Bot 已迁移至「{dest}」。本机副本仅保留查看，不再接新活。"
                )
                .into()
            } else {
                format!(
                    "This Bot moved to \"{dest}\". The local copy is read-only and takes no new work."
                )
                .into()
            };
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("warning"))
                .bg(t.c("warning-tint"))
                .child(icon("ComputerIcon", 14.0, t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-primary"))
                        .child(msg),
                )
        });

        let pending_auth_banner = (!is_remote_offline
            && !bot.paused
            && bot.relocated_to.is_none()
            && self.live_bots.detail_tab != LiveDetailTab::Overview
            && settings_badge_count > 0)
            .then(|| {
                let msg: SharedString = if t.zh {
                    format!(
                        "{} 有 {settings_badge_count} 项授权请求或升级等待你确认。",
                        bot.name
                    )
                    .into()
                } else {
                    format!(
                        "{} has {settings_badge_count} authorization request(s) awaiting your review.",
                        bot.name
                    )
                    .into()
                };
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("warning"))
                    .bg(t.c("warning-tint"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("Shield01Icon", 14.0, t.c("warning")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .child(msg),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-bot-banner-review-grants",
                            Some("Shield01Icon"),
                            t.tr("Review", "立即处理"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.detail_tab = LiveDetailTab::Overview;
                            cx.notify();
                        })),
                    )
            });

        let paused_banner =
            (!is_remote_offline && bot.relocated_to.is_none() && bot.paused).then(|| {
                let bot_id_resume = bot.id.clone();
                row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("warning-tint"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.0))
                        .child(icon("PauseIcon", 14.0, t.c("warning")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(t.tr(
                                    "This Bot is paused. Resume it before sending new messages.",
                                    "此 Bot 已暂停，恢复后才能发起新的对话消息。",
                                )),
                        ),
                )
                .child(
                    action_btn(
                        "live-bot-banner-resume",
                        Some("PlayIcon"),
                        t.tr("Resume", "恢复"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_live_bot_paused(bot_id_resume.clone(), false, cx);
                    })),
                )
            });

        let tab_body: AnyElement = match self.live_bots.detail_tab {
            LiveDetailTab::Chat => self
                .render_live_bot_chat_tab(bot, narrow, window, cx)
                .into_any_element(),
            LiveDetailTab::Work => self
                .render_live_bot_work_tab(
                    bot,
                    work.unwrap_or_else(|| self.live_bot_work_view(bot)),
                    cx,
                )
                .into_any_element(),
            LiveDetailTab::Space => self.render_bot_space(&bot.id, window, cx),
            LiveDetailTab::Overview => self
                .render_live_bot_overview_tab(bot, window, cx)
                .into_any_element(),
        };

        col()
            .w_full()
            .gap(px(12.0))
            .child(header)
            .when_some(delete_confirm_card, |el, card| el.child(card))
            .when_some(move_home_confirm_card, |el, card| el.child(card))
            .when_some(takeover_confirm_card, |el, card| el.child(card))
            .when_some(offline_banner, |el, banner| el.child(banner))
            .when_some(relocated_banner, |el, banner| el.child(banner))
            .when_some(pending_auth_banner, |el, banner| el.child(banner))
            .when_some(paused_banner, |el, banner| el.child(banner))
            .child(tab_body)
    }

    /// Upstream-aligned `BotStateBanner` local takeover confirmation card for an offline remote Bot.
    fn render_takeover_bot_confirm(
        &self,
        bot: &LiveBot,
        confirm: &BotTakeoverConfirm,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let host_name = &confirm.host_name;
        col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(t.c("border-strong"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("ComputerIcon", 16.0, t.c("text-primary")))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(if t.zh {
                                format!("在本机接管「{}」？", bot.name)
                            } else {
                                format!("Take over \"{}\" on this computer?", bot.name)
                            }),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .line_height(px(17.5))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!(
                            "当「{host_name}」离线时，你可以在本机接管并继续使用「{}」。",
                            bot.name
                        )
                    } else {
                        format!(
                            "While {host_name} is offline, you can take over \"{}\" on this computer and continue working with it.",
                            bot.name
                        )
                    }),
            )
            .child(
                col()
                    .gap(px(5.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Restores here", "本机恢复"),
                                t.c("info-tint"),
                                t.c("info"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Identity, ROLE.md, settings, limits, and synced Bot memory.",
                                        "身份、ROLE.md、模型/权限设置、防线限制及已同步的 Bot 记忆。",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Stays", "留在原机"),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Workspace files, project grants, channels, and webhooks stay on the remote computer.",
                                        "工作区文件、项目授权、外部渠道与 Webhook 留在原电脑上。",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("On reconnect", "重新上线后"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "The old copy pauses automatically so two copies never run the same Bot.",
                                        "原电脑恢复上线后旧副本会自动暂停，避免两台电脑同时运行同一个 Bot。",
                                    )),
                            ),
                    ),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "live-bot-takeover-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.confirm_takeover_bot = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-takeover-confirm",
                            Some("Tick02Icon"),
                            t.tr("Take over here", "确认在本机接管"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_takeover_live_bot(cx);
                        })),
                    ),
            )
    }

    /// Upstream-aligned `ComputerSection` move-home confirmation card.
    fn render_move_home_confirm(
        &self,
        bot: &LiveBot,
        confirm: &MoveHomeConfirm,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let moving = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::MoveHome { bot_id, .. }) if bot_id == &bot.id
        );
        let busy = bot.active_count > 0;
        let dest_name = confirm.host_name.clone();
        col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(t.c("border-strong"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("ComputerIcon", 16.0, t.c("text-primary")))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(if t.zh {
                                format!("将「{}」迁移到 {dest_name}？", bot.name)
                            } else {
                                format!("Move \"{}\" to {dest_name}?", bot.name)
                            }),
                    ),
            )
            .child(
                col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Moves", "一并迁移"),
                                t.c("info-tint"),
                                t.c("info"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "ROLE.md, settings, memory, workspace files, and grants.",
                                        "职责说明、配置、记忆、工作区文件与授权关系。",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Cleaned here", "本机清理"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Local Bot copy is removed and bound local routines are paused; channel secrets are not transferred.",
                                        "本机副本将被清理、本机定时任务暂停；渠道与 Webhook 密钥不会跨机传输。",
                                    )),
                            ),
                    ),
            )
            .when(busy, |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "Finish or cancel active work before moving this Bot.",
                            "请等待或取消当前活跃工作后再迁移主电脑。",
                        )),
                )
            })
            .child(
                row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "live-bot-move-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.confirm_move_home = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-move-confirm",
                            Some("Tick02Icon"),
                            if moving {
                                t.tr("Moving…", "迁移中…")
                            } else {
                                t.tr("Move Bot", "确认迁移")
                            },
                            !busy && !moving,
                            t,
                        )
                        .when(busy || self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !busy {
                                this.confirm_move_home_live_bot(cx);
                            }
                        })),
                    ),
            )
    }

    /// Upstream-aligned `DeleteBotDialog` confirmation card: lists what goes and what stays
    /// (with live `bots.keptWork` counts), warns on active work, and lets user toggle `keepSessions`.
    fn render_delete_bot_confirm(
        &self,
        bot: &LiveBot,
        keep_sessions: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let deleting = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::Delete(id)) if id == &bot.id
        );
        let kept = self
            .live_bots
            .kept_work
            .as_ref()
            .filter(|k| k.bot_id == bot.id);
        let chat_count = bot.chats.len();

        let lede: SharedString = if bot.active_count > 0 {
            if t.zh {
                format!(
                    "删除「{}」将立即停止它正在执行的 {} 项工作，并移除其对话、记忆、工作区与入口配置。",
                    bot.name, bot.active_count
                )
                .into()
            } else {
                format!(
                    "Deleting \"{}\" will stop its {} active work item(s) and remove its chats, memory, workspace, and entries.",
                    bot.name, bot.active_count
                )
                .into()
            }
        } else if t.zh {
            format!(
                "确定删除「{}」？它的对话、记忆、工作区和外部入口将被一并移除，此操作无法撤销。",
                bot.name
            )
            .into()
        } else {
            format!(
                "Delete \"{}\"? Its chats, memory, workspace, and entries will be permanently removed.",
                bot.name
            )
            .into()
        };

        let goes_line: SharedString = if t.zh {
            format!(
                "{chat_count} 段对话 · {} 条记忆 · Bot 工作区与角色文件",
                bot.memory_count
            )
            .into()
        } else {
            format!(
                "{chat_count} chat(s) · {} memory entries · Bot workspace & ROLE.md",
                bot.memory_count
            )
            .into()
        };

        let bound_routines: Vec<&str> = self
            .live_routines
            .routines
            .iter()
            .filter(|r| r.bot_id.as_deref() == Some(bot.id.as_str()))
            .map(|r| r.name.as_str())
            .collect();
        let routines_note = if bound_routines.is_empty() {
            String::new()
        } else if bound_routines.len() == 1 {
            if t.zh {
                format!(" · 定时任务「{}」保留（将解绑 Bot）", bound_routines[0])
            } else {
                format!(
                    " · Routine \"{}\" stays (detached from Bot)",
                    bound_routines[0]
                )
            }
        } else if t.zh {
            format!(" · {} 个定时任务保留（将解绑 Bot）", bound_routines.len())
        } else {
            format!(
                " · {} routines stay (detached from Bot)",
                bound_routines.len()
            )
        };

        let stays_line: SharedString = match kept {
            Some(k) if k.sessions > 0 => {
                let projs = if k.projects.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", k.projects.join(", "))
                };
                if keep_sessions {
                    if t.zh {
                        format!(
                            "{} 个项目工作会话将保留在你名下{projs}{routines_note}",
                            k.sessions
                        )
                        .into()
                    } else {
                        format!(
                            "{} project work session(s) stay as yours{projs}{routines_note}",
                            k.sessions
                        )
                        .into()
                    }
                } else if t.zh {
                    format!(
                        "已取消保留：这 {} 个项目工作会话也将一并删除{projs}{routines_note}",
                        k.sessions
                    )
                    .into()
                } else {
                    format!(
                        "Unchecked: these {} project work session(s) will also be deleted{projs}{routines_note}",
                        k.sessions
                    )
                    .into()
                }
            }
            _ => {
                if routines_note.is_empty() {
                    t.tr(
                        "Project work sessions stay as your own when kept.",
                        "勾选保留时，它在各项目里跑过的工作会话会继续留在你名下。",
                    )
                    .into()
                } else {
                    format!(
                        "{}{routines_note}",
                        t.tr(
                            "Project work sessions stay as your own when kept.",
                            "勾选保留时，它在各项目里跑过的工作会话会继续留在你名下。",
                        )
                    )
                    .into()
                }
            }
        };

        col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("Alert02Icon", 16.0, t.c("danger")))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("danger"))
                            .child(if t.zh {
                                format!("删除 Bot「{}」", bot.name)
                            } else {
                                format!("Delete \"{}\"", bot.name)
                            }),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .line_height(px(17.5))
                    .text_color(t.c("text-primary"))
                    .child(lede),
            )
            .child(
                col()
                    .gap(px(4.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Removed", "一并删除"),
                                t.c("danger-tint"),
                                t.c("danger"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(goes_line),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(pill_badge(
                                t.tr("Stays", "保留项"),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(stays_line),
                            ),
                    ),
            )
            .child(
                row()
                    .id("live-bot-delete-keep-sessions")
                    .gap(px(8.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(c) = this.live_bots.confirm_delete_bot.as_mut() {
                            c.keep_sessions = !c.keep_sessions;
                            cx.notify();
                        }
                    }))
                    .child(kettu_checkbox(keep_sessions, t))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(t.tr(
                                "Keep project work sessions under my projects",
                                "保留它在各项目中运行过的工作会话",
                            )),
                    ),
            )
            .child({
                let bid_export = bot.id.clone();
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "live-bot-delete-export-first",
                            Some("Download04Icon"),
                            t.tr("Export backup first…", "先导出备份…"),
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.export_live_bot(bid_export.clone(), cx);
                        })),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(
                                action_btn(
                                    "live-bot-delete-cancel",
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.confirm_delete_bot = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-bot-delete-confirm",
                                    Some("Delete02Icon"),
                                    if deleting {
                                        t.tr("Deleting…", "删除中…")
                                    } else {
                                        t.tr("Delete Bot", "确认删除")
                                    },
                                    true,
                                    t,
                                )
                                .bg(t.c("danger"))
                                .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm_delete_live_bot(cx);
                                    },
                                )),
                            ),
                    )
            })
    }

    pub(super) fn live_bot_agent_label(&self, agent_id: &str) -> String {
        if let Some(live) = self.live.as_ref()
            && let Some(found) = live.agents().iter().find(|a| a.id == agent_id)
        {
            return found.name.clone();
        }
        agent_id.to_string()
    }
}

pub(super) fn bot_status_colors(
    status: &str,
    paused: bool,
    t: Theme,
) -> (gpui::Hsla, gpui::Hsla, gpui::Hsla) {
    if paused || status == "paused" {
        return (
            t.c("bg-subtle"),
            t.c("text-secondary"),
            t.c("text-tertiary"),
        );
    }
    match status {
        "needs_you" => (t.c("danger-tint"), t.c("danger"), t.c("danger")),
        "running" => (t.c("warning-tint"), t.c("warning"), t.c("warning")),
        _ => (t.c("success-tint"), t.c("success"), t.c("success")),
    }
}

pub(super) fn request_status_colors(status: &str, t: Theme) -> (gpui::Hsla, gpui::Hsla) {
    match status {
        "running" | "queued" | "received" => (t.c("info-tint"), t.c("info")),
        "waiting_user" | "waiting_host" | "approval_timeout" => {
            (t.c("warning-tint"), t.c("warning"))
        }
        "delivered" => (t.c("success-tint"), t.c("success")),
        "failed" | "expired" => (t.c("danger-tint"), t.c("danger")),
        _ => (t.c("bg-subtle"), t.c("text-secondary")),
    }
}

pub(super) fn session_status_label(status: &str, t: Theme) -> &'static str {
    match status {
        "starting" => t.tr("Starting", "启动中"),
        "running" => t.tr("Running", "运行中"),
        "awaiting_permission" => t.tr("Needs approval", "等待审批"),
        "ready" => t.tr("Ready", "就绪"),
        "failed" => t.tr("Failed", "失败"),
        "auth_required" => t.tr("Auth required", "需要登录"),
        _ => t.tr("Idle", "空闲"),
    }
}

fn render_live_bots_skeleton(t: Theme) -> Div {
    let block = |w_px: f32, h_px: f32| {
        div()
            .w(px(w_px))
            .h(px(h_px))
            .rounded(px(6.0))
            .bg(t.c("shell-chip"))
    };
    col().w_full().gap(px(10.0)).children((0..3).map(|_| {
        surface_card(t)
            .p(px(16.0))
            .gap(px(10.0))
            .child(
                row().gap(px(10.0)).child(block(36.0, 36.0)).child(
                    col()
                        .gap(px(6.0))
                        .child(block(140.0, 14.0))
                        .child(block(96.0, 10.0)),
                ),
            )
            .child(block(260.0, 12.0))
    }))
}
