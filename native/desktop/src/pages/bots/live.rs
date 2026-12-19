//! Real local-host Bots workbench rendered in GPUI `--live` mode.
//! Never synthesizes placeholder Bots or falls back to demo state when loading, empty, or failed.
use gpui::{AnyElement, Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
};

use crate::{
    Workbench,
    bots_live::{
        FormGrantLevel, LiveBot, LiveBotMode, LiveBotRequest, LiveDetailTab, MutationKind,
        SafeLevel, WorkFilter, WorkGroup, bot_status_label, bots_error_label, channel_state_label,
        grant_level_label, is_valid_bot_handle, request_error_kind_label, request_source_label,
        request_status_label, slugify_bot_handle, work_group_of,
    },
    host::live::{self as host_live, Availability},
    pages::kit::{
        BotPalette, action_btn, bot_avatar_box, chip_btn, empty_card, kettu_checkbox, pill_badge,
        seg_btn, seg_track, status_dot, surface_card,
    },
    sidebar::agent_mark_color,
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
};

const BOTS_SIDE_PAD: f32 = 20.0;
const SPLIT_MIN_WIDTH: f32 = 860.0;

impl Workbench {
    fn ensure_live_bots_inputs(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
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

        if let Some(reason) = host_error {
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

        if disconnected {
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

        if !ready {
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
        self.ensure_bot_channels(cx);
        self.sync_live_bot_chat_input(window, cx);
        let loaded = self.live_bots.is_loaded_for(self.active);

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

        let body = if self.live_bots.bots.is_empty() && self.live_bots.mode == LiveBotMode::Browse {
            self.render_live_bots_empty(cx)
        } else if narrow {
            if self.live_bots.mode != LiveBotMode::Browse || self.live_bots.narrow_detail_open {
                self.render_live_bots_right_pane(true, cx)
            } else {
                self.render_live_bots_list_pane(cx)
            }
        } else {
            row()
                .items_start()
                .gap(px(14.0))
                .child(
                    div()
                        .w(px(300.0))
                        .flex_none()
                        .child(self.render_live_bots_list_pane(cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_live_bots_right_pane(false, cx)),
                )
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
        empty_card(
            "Message01Icon",
            t.tr("No Bots on this computer yet", "这台电脑上还没有 Bot"),
            t.tr(
                "Create a persistent Bot with its own role and explicit project grants, then chat with it or track its work here.",
                "创建一个常驻 Bot，配置职责与明确的项目授权，随后可在这里与它对话或查看它的工作。",
            ),
            t,
        )
        .child(
            div().mt(px(8.0)).child(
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
            ),
        )
    }

    fn render_live_bots_list_pane(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let selected_id = self.live_bots.selected_bot_id.as_deref();
        let mut list = col().w_full().gap(px(8.0));

        for (i, bot) in self.live_bots.bots.iter().enumerate() {
            let selected =
                self.live_bots.mode == LiveBotMode::Browse && selected_id == Some(bot.id.as_str());
            let bot_id = bot.id.clone();
            let mark = host_live::mark(&bot.agent_id);
            let agent_name = self.live_bot_agent_label(&bot.agent_id);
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
                            .child(bot_avatar_box(
                                bot.avatar.palette(),
                                bot.avatar.badge_name(&bot.name),
                                36.0,
                                t,
                            ))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        row()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("text-primary"))
                                                    .child(bot.name.clone()),
                                            )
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
                                    .child(div().truncate().child(agent_name)),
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

    fn render_live_bots_right_pane(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Div {
        match &self.live_bots.mode {
            LiveBotMode::Create => self.render_live_bot_form(None, narrow, cx),
            LiveBotMode::Edit(bot_id) => {
                self.render_live_bot_form(Some(bot_id.clone()), narrow, cx)
            }
            LiveBotMode::Browse => {
                if let Some(bot) = self.live_bots.selected_bot().cloned() {
                    self.render_live_bot_detail(&bot, narrow, cx)
                } else {
                    empty_card(
                        "Message01Icon",
                        self.theme.tr("Select a Bot", "选择一个 Bot"),
                        self.theme.tr(
                            "Pick a Bot from the list to inspect its details, view its work, or start a conversation.",
                            "从左侧选择一个 Bot 查看详情、工作记录或发起对话。",
                        ),
                        self.theme,
                    )
                }
            }
        }
    }

    fn render_live_bot_detail(
        &self,
        bot: &LiveBot,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mark = host_live::mark(&bot.agent_id);
        let agent_name = self.live_bot_agent_label(&bot.agent_id);
        let (badge_bg, badge_fg, _) = bot_status_colors(&bot.status, bot.paused, t);
        let pausing = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::SetPaused(id)) if id == &bot.id
        );
        let bot_id_pause = bot.id.clone();
        let bot_id_edit = bot.id.clone();
        let next_paused = !bot.paused;

        let active_req_count = self
            .live_bots
            .requests
            .iter()
            .filter(|r| r.bot_id == bot.id && !r.archived && r.is_active())
            .count();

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
                            .child(bot_avatar_box(
                                bot.avatar.palette(),
                                bot.avatar.badge_name(&bot.name),
                                44.0,
                                t,
                            ))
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
                                                    .child(agent_name),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.0))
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
                                        this.live_bots.detail_tab = LiveDetailTab::Chat;
                                        this.live_bots.inspect_work_session_id = None;
                                        this.live_bots.confirm_cancel_request = None;
                                        this.live_bots.clear_history_view();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                seg_btn(
                                    "live-bot-tab-work",
                                    t.tr("Work", "工作"),
                                    (active_req_count > 0).then_some(active_req_count),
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
                                    "live-bot-tab-overview",
                                    t.tr("Overview", "概览"),
                                    None,
                                    self.live_bots.detail_tab == LiveDetailTab::Overview,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.detail_tab = LiveDetailTab::Overview;
                                        this.live_bots.renaming_chat = None;
                                        this.live_bots.confirm_cancel_request = None;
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
                                if t.zh {
                                    format!("{} 项项目授权", bot.project_grants.len())
                                } else {
                                    format!("{} project grants", bot.project_grants.len())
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

        let paused_banner = bot.paused.then(|| {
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

        let tab_body = match self.live_bots.detail_tab {
            LiveDetailTab::Chat => self.render_live_bot_chat_tab(bot, cx),
            LiveDetailTab::Work => self.render_live_bot_work_tab(bot, cx),
            LiveDetailTab::Overview => self.render_live_bot_overview_tab(bot, cx),
        };

        col()
            .w_full()
            .gap(px(12.0))
            .child(header)
            .when_some(paused_banner, |el, banner| el.child(banner))
            .child(tab_body)
    }

    fn render_live_bot_chat_tab(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let active_chats: Vec<_> = bot.active_chats().collect();
        let archived_chats: Vec<_> = bot.archived_chats().collect();
        let active_chat = bot.active_chat(self.live_bots.selected_chat_id.as_deref());
        let active_chat_id = active_chat.map(|c| c.id.as_str());
        let active_is_archived = active_chat.is_some_and(|c| c.archived);
        let active_session_id =
            bot.active_chat_session_id(self.live_bots.selected_chat_id.as_deref());
        let sending = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::SendChat { bot_id: id, .. }) if id == &bot.id
        );
        let creating_chat = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::NewChat(id)) if id == &bot.id
        );
        let bot_id_new = bot.id.clone();

        let mut chat_strip = row().flex_wrap().gap(px(6.0));
        for (ci, chat) in active_chats.iter().enumerate() {
            let cid = chat.id.clone();
            let is_active = active_chat_id == Some(chat.id.as_str());
            let mut label = if !chat.title.is_empty() {
                chat.title.clone()
            } else if chat.is_default || chat.kind == "main" {
                t.tr("Main chat", "主对话").to_string()
            } else if t.zh {
                format!("对话 {}", ci + 1)
            } else {
                format!("Chat {}", ci + 1)
            };
            if chat.is_default {
                label = format!("★ {label}");
            }
            if let Some(level) = chat.level.as_deref() {
                label = format!("{label} · {}", grant_level_label(level, t));
            }
            chat_strip = chat_strip.child(
                chip_btn(("live-bot-chat-chip", ci), label, is_active, t).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.select_live_bot_chat(cid.clone(), window, cx);
                    },
                )),
            );
        }
        chat_strip = chat_strip.child(
            action_btn(
                "live-bot-new-chat",
                Some("Add01Icon"),
                if creating_chat {
                    t.tr("Opening…", "创建中…")
                } else {
                    t.tr("New chat", "新对话")
                },
                false,
                t,
            )
            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.start_live_bot_new_chat(bot_id_new.clone(), cx);
            })),
        );
        if !archived_chats.is_empty() {
            let show_archived = self.live_bots.show_archived_chats || active_is_archived;
            let arch_label: SharedString = if t.zh {
                format!("已归档 ({})", archived_chats.len()).into()
            } else {
                format!("Archived ({})", archived_chats.len()).into()
            };
            chat_strip = chat_strip.child(
                chip_btn("live-bot-archived-toggle", arch_label, show_archived, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.live_bots.show_archived_chats = !this.live_bots.show_archived_chats;
                        cx.notify();
                    }),
                ),
            );
        }
        if bot.channel_chat_count > 0 {
            chat_strip = chat_strip.child(pill_badge(
                if t.zh {
                    format!("另有 {} 个渠道对话", bot.channel_chat_count)
                } else {
                    format!("+{} channel chats", bot.channel_chat_count)
                },
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ));
        }

        let archived_strip = ((self.live_bots.show_archived_chats || active_is_archived)
            && !archived_chats.is_empty())
        .then(|| {
            let mut chips = row().flex_wrap().gap(px(6.0));
            for (ai, chat) in archived_chats.iter().enumerate() {
                let cid = chat.id.clone();
                let is_active = active_chat_id == Some(chat.id.as_str());
                let label = if !chat.title.is_empty() {
                    chat.title.clone()
                } else if t.zh {
                    format!("已归档对话 {}", ai + 1)
                } else {
                    format!("Archived chat {}", ai + 1)
                };
                chips = chips.child(
                    chip_btn(("live-bot-archived-chip", ai), label, is_active, t).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.select_live_bot_chat(cid.clone(), window, cx);
                        }),
                    ),
                );
            }
            col()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .gap(px(6.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"))
                .child(
                    row()
                        .gap(px(6.0))
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(icon("Archive01Icon", 12.5, t.c("text-tertiary")))
                        .child(t.tr(
                            "Archived chats (read-only until restored)",
                            "已归档对话（只读，恢复后可继续发送）",
                        )),
                )
                .child(chips)
        });

        let chat_controls = active_chat.map(|chat| {
            let cid = chat.id.clone();
            let bid = bot.id.clone();
            let renaming_this = self
                .live_bots
                .renaming_chat
                .as_ref()
                .is_some_and(|(b, c)| b == &bot.id && c == &chat.id);
            let saving_rename = matches!(
                self.live_bots.mutation_kind(),
                Some(MutationKind::RenameChat { bot_id, chat_id })
                    if bot_id == &bot.id && chat_id == &chat.id
            );
            let setting_default = matches!(
                self.live_bots.mutation_kind(),
                Some(MutationKind::SetDefaultChat { bot_id, chat_id })
                    if bot_id == &bot.id && chat_id == &chat.id
            );
            let archiving = matches!(
                self.live_bots.mutation_kind(),
                Some(MutationKind::ArchiveChat { bot_id, chat_id })
                    if bot_id == &bot.id && chat_id == &chat.id
            );
            let restoring = matches!(
                self.live_bots.mutation_kind(),
                Some(MutationKind::RestoreChat { bot_id, chat_id })
                    if bot_id == &bot.id && chat_id == &chat.id
            );
            let can_archive =
                !chat.archived && (chat.session_id.is_some() || active_chats.len() > 1);
            let current_title = if !chat.title.is_empty() {
                chat.title.clone()
            } else if chat.is_default || chat.kind == "main" {
                t.tr("Main chat", "主对话").to_string()
            } else {
                String::new()
            };

            let mut bar = row().flex_wrap().justify_between().gap(px(8.0)).child(
                row().flex_wrap().gap(px(6.0)).child(if chat.archived {
                    pill_badge(
                        t.tr("Archived · Read-only", "已归档 · 只读"),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )
                } else if chat.is_default {
                    pill_badge(
                        t.tr("Default chat", "默认对话"),
                        t.c("info-tint"),
                        t.c("info"),
                    )
                } else {
                    pill_badge(
                        t.tr("Active chat", "当前对话"),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )
                }),
            );

            let mut actions = row().flex_wrap().gap(px(6.0));
            if chat.archived {
                let bid_restore = bid.clone();
                let cid_restore = cid.clone();
                actions = actions.child(
                    action_btn(
                        "live-bot-chat-restore",
                        Some("ArrowReloadHorizontalIcon"),
                        if restoring {
                            t.tr("Restoring…", "恢复中…")
                        } else {
                            t.tr("Restore", "恢复对话")
                        },
                        true,
                        t,
                    )
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.restore_live_bot_chat(bid_restore.clone(), cid_restore.clone(), cx);
                    })),
                );
            } else {
                if !renaming_this {
                    let bid_ren = bid.clone();
                    let cid_ren = cid.clone();
                    let cur_title = current_title.clone();
                    actions = actions.child(
                        action_btn(
                            "live-bot-chat-rename",
                            Some("PencilEdit02Icon"),
                            t.tr("Rename", "改名"),
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.begin_rename_live_bot_chat(
                                    bid_ren.clone(),
                                    cid_ren.clone(),
                                    cur_title.clone(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );
                }
                if !chat.is_default {
                    let bid_def = bid.clone();
                    let cid_def = cid.clone();
                    actions = actions.child(
                        action_btn(
                            "live-bot-chat-set-default",
                            Some("StarIcon"),
                            if setting_default {
                                t.tr("Updating…", "设置中…")
                            } else {
                                t.tr("Set default", "设为默认")
                            },
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_default_live_bot_chat(bid_def.clone(), cid_def.clone(), cx);
                        })),
                    );
                }
                if can_archive {
                    let bid_arch = bid.clone();
                    let cid_arch = cid.clone();
                    actions = actions.child(
                        action_btn(
                            "live-bot-chat-archive",
                            Some("Archive01Icon"),
                            if archiving {
                                t.tr("Archiving…", "归档中…")
                            } else {
                                t.tr("Archive", "归档")
                            },
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.archive_live_bot_chat(bid_arch.clone(), cid_arch.clone(), cx);
                        })),
                    );
                }
            }
            bar = bar.child(actions);

            let rename_row = (renaming_this && !chat.archived).then(|| {
                let mut edit_row = row()
                    .w_full()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"));
                if let Some(rename_ent) = &self.live_bots.rename_chat_input {
                    edit_row = edit_row.child(
                        Input::new(rename_ent)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    );
                }
                edit_row
                    .child(
                        action_btn(
                            "live-bot-chat-rename-save",
                            Some("Tick02Icon"),
                            if saving_rename {
                                t.tr("Saving…", "保存中…")
                            } else {
                                t.tr("Save", "保存")
                            },
                            true,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit_rename_live_bot_chat(cx);
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-chat-rename-cancel",
                            Some("Cancel01Icon"),
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.renaming_chat = None;
                            cx.notify();
                        })),
                    )
            });

            col()
                .w_full()
                .gap(px(8.0))
                .child(bar)
                .when_some(rename_row, |el, r| el.child(r))
        });

        let transcript_card = self.render_live_transcript_card(
            &bot.id,
            active_session_id,
            false,
            active_is_archived,
            cx,
        );

        let bottom_area = if let Some(chat) = active_chat.filter(|c| c.archived) {
            let bid_restore = bot.id.clone();
            let cid_restore = chat.id.clone();
            surface_card(t).p(px(12.0)).child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("Archive01Icon", 14.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "This chat is archived. Restore it before sending new messages.",
                                        "此对话已归档，恢复后才能继续发送新消息。",
                                    )),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-bot-composer-restore",
                            Some("ArrowReloadHorizontalIcon"),
                            t.tr("Restore", "恢复对话"),
                            true,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.restore_live_bot_chat(bid_restore.clone(), cid_restore.clone(), cx);
                        })),
                    ),
            )
        } else {
            let chat_text_empty = self
                .live_bots
                .chat_input
                .as_ref()
                .is_none_or(|e| e.read(cx).value().trim().is_empty());
            let can_send =
                !bot.paused && !sending && !self.live_bots.is_mutating() && !chat_text_empty;

            let mut composer = surface_card(t).p(px(12.0)).gap(px(8.0));
            if let Some(chat_ent) = &self.live_bots.chat_input {
                composer = composer.child(
                    row()
                        .gap(px(10.0))
                        .child(
                            Input::new(chat_ent)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary"))
                                .px_0()
                                .py_0(),
                        )
                        .child(
                            action_btn(
                                "live-bot-send-chat",
                                Some("ArrowUp01Icon"),
                                if sending {
                                    t.tr("Sending…", "发送中…")
                                } else {
                                    t.tr("Send", "发送")
                                },
                                can_send,
                                t,
                            )
                            .role(gpui::Role::Button)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                            .when(!can_send, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send_live_bot_chat(cx);
                            })),
                        ),
                );
            }
            composer.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Unsent drafts are preserved per chat. Messages are sent only when you press Enter or click Send.",
                        "未发送内容会按对话独立保留，仅在你主动按回车或点击发送时发起回合。",
                    )),
            )
        };

        col()
            .w_full()
            .gap(px(10.0))
            .child(chat_strip)
            .when_some(archived_strip, |el, strip| el.child(strip))
            .when_some(chat_controls, |el, ctrl| el.child(ctrl))
            .child(transcript_card)
            .child(bottom_area)
    }

    fn render_live_transcript_card(
        &self,
        bot_id: &str,
        session_id: Option<&str>,
        work_view: bool,
        archived_chat: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(sid) = session_id else {
            return surface_card(t).p(px(20.0)).items_center().gap(px(6.0)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(if archived_chat {
                        t.tr(
                            "This archived chat has no recorded transcript.",
                            "此已归档对话暂无会话记录。",
                        )
                    } else {
                        t.tr(
                            "No messages yet. Type below and send to start a real conversation with this Bot.",
                            "还没有对话记录。在下方输入内容并主动发送，即可发起真实会话。",
                        )
                    }),
            );
        };

        let is_current = self.live_bots.history_session_id.as_deref() == Some(sid);
        let loading = self.live_bots.is_history_loading();
        let bid_reload = bot_id.to_string();
        let sid_reload = sid.to_string();

        let mut head = row()
            .justify_between()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                row()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(if work_view {
                                t.tr("Work transcript (watch-only)", "工作会话记录（只读查看）")
                            } else if archived_chat || self.live_bots.history_read_only {
                                t.tr("Archived conversation (read-only)", "已归档对话（只读）")
                            } else {
                                t.tr("Conversation", "对话记录")
                            }),
                    )
                    .when_some(
                        is_current
                            .then_some(self.live_bots.history_status.as_deref())
                            .flatten(),
                        |el, st| {
                            el.child(pill_badge(
                                session_status_label(st, t),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            ))
                        },
                    ),
            )
            .child(
                row()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            if work_view {
                                "live-bot-work-hist-refresh"
                            } else {
                                "live-bot-chat-hist-refresh"
                            },
                            Some("RefreshIcon"),
                            if loading {
                                t.tr("Loading…", "读取中…")
                            } else {
                                t.tr("Refresh", "刷新")
                            },
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_bot_history(
                                bid_reload.clone(),
                                sid_reload.clone(),
                                cx,
                            );
                        })),
                    )
                    .when(work_view, |el| {
                        el.child(
                            action_btn(
                                "live-bot-work-hist-close",
                                Some("Cancel01Icon"),
                                t.tr("Close", "收起"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.inspect_work_session_id = None;
                                this.live_bots.clear_history_view();
                                cx.notify();
                            })),
                        )
                    }),
            );

        if loading && !is_current {
            head = head.child(pill_badge(
                t.tr("Reading…", "载入中…"),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ));
        }

        let mut card = surface_card(t).p(px(14.0)).gap(px(10.0)).child(head);

        if let Some(code) = self.live_bots.history_error.as_deref() {
            return card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(bots_error_label(code, t)),
            );
        }

        if !is_current {
            return card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading transcript…", "正在载入会话记录…")),
            );
        }

        if self.live_bots.history_entries.is_empty() {
            return card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No messages recorded yet.", "暂无消息记录。")),
            );
        }

        let mut entries_col = col().gap(px(8.0));
        for (ei, entry) in self.live_bots.history_entries.iter().enumerate() {
            let (role_label, bg, border, text_color) = match entry.kind.as_str() {
                "user" => (
                    t.tr("You", "你"),
                    t.c("bg-selected"),
                    t.c("border-default"),
                    t.c("text-primary"),
                ),
                "agent" => (
                    t.tr("Bot", "Bot"),
                    t.c("bg-app"),
                    t.c("border-subtle"),
                    t.c("text-primary"),
                ),
                "tool" => (
                    t.tr("Tool", "工具"),
                    t.c("bg-subtle"),
                    t.c("border-subtle"),
                    t.c("text-secondary"),
                ),
                "error" => (
                    t.tr("Error", "错误"),
                    t.c("danger-tint"),
                    t.c("danger-border"),
                    t.c("danger"),
                ),
                _ => (
                    t.tr("Notice", "提示"),
                    t.c("warning-tint"),
                    t.c("border-subtle"),
                    t.c("text-secondary"),
                ),
            };
            let display_text: SharedString = if entry.kind == "error" {
                t.tr(
                    "The turn ended with an error. Check the host logs or retry.",
                    "本轮执行出错，请核对主机状态后重试。",
                )
                .into()
            } else if entry.text.is_empty() && entry.streaming {
                t.tr("Responding…", "正在回复…").into()
            } else {
                entry.text.clone().into()
            };
            entries_col = entries_col.child(
                col()
                    .id(("live-bot-entry", ei))
                    .p(px(10.0))
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-tertiary"))
                                            .child(role_label),
                                    )
                                    .when_some(entry.status.as_deref(), |el, st| {
                                        el.child(pill_badge(
                                            st.to_string(),
                                            t.c("bg-surface"),
                                            t.c("text-tertiary"),
                                        ))
                                    })
                                    .when(entry.streaming, |el| {
                                        el.child(pill_badge(
                                            t.tr("Streaming", "输出中"),
                                            t.c("info-tint"),
                                            t.c("info"),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(entry.id.chars().take(8).collect::<String>()),
                            ),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(text_color)
                            .child(display_text),
                    ),
            );
        }

        card = card.child(entries_col);
        card
    }

    fn render_live_bot_work_tab(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let filter = self.live_bots.work_filter;
        let bot_requests: Vec<&LiveBotRequest> = self
            .live_bots
            .requests
            .iter()
            .filter(|r| r.bot_id == bot.id && !r.archived)
            .collect();
        let needs_you_count = bot_requests
            .iter()
            .filter(|r| work_group_of(&r.status) == WorkGroup::NeedsYou)
            .count();
        let items: Vec<&LiveBotRequest> = bot_requests
            .into_iter()
            .filter(|r| match filter {
                WorkFilter::All => true,
                WorkFilter::NeedsYou => work_group_of(&r.status) == WorkGroup::NeedsYou,
                WorkFilter::Active => r.is_active(),
                WorkFilter::Ended => !r.is_active(),
            })
            .collect();

        let needs_label: SharedString = if needs_you_count > 0 {
            if t.zh {
                format!("待你处理 ({needs_you_count})").into()
            } else {
                format!("Needs you ({needs_you_count})").into()
            }
        } else {
            t.tr("Needs you", "待你处理").into()
        };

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
                            this.live_bots.confirm_cancel_request = None;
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
                            this.live_bots.confirm_cancel_request = None;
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
                            this.live_bots.confirm_cancel_request = None;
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
                            this.live_bots.confirm_cancel_request = None;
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

        let mut wrap = col().w_full().gap(px(10.0)).child(filter_row);

        if let Some(inspected) = self.live_bots.inspect_work_session_id.as_deref() {
            wrap = wrap.child(self.render_live_transcript_card(
                &bot.id,
                Some(inspected),
                true,
                false,
                cx,
            ));
        }

        if items.is_empty() {
            return wrap.child(empty_card(
                "Clock01Icon",
                t.tr("No work items", "暂无工作记录"),
                t.tr(
                    "Work sessions dispatched by this Bot appear here with their live status.",
                    "此 Bot 派发的工作会话会带着实时状态显示在这里。",
                ),
                t,
            ));
        }

        let mut ri = 0usize;
        for group in WorkGroup::ALL {
            let group_items: Vec<&LiveBotRequest> = items
                .iter()
                .copied()
                .filter(|r| work_group_of(&r.status) == group)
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
                let (st_bg, st_fg) = request_status_colors(&req.status, t);
                let mark = host_live::mark(&req.agent_id);
                let agent_name = self.live_bot_agent_label(&req.agent_id);
                let target_label: SharedString = if req.workspace {
                    t.tr("Bot workspace", "Bot 工作区").into()
                } else if req.remote_host {
                    if req.project_name.is_empty() {
                        t.tr("Remote computer", "远程电脑").into()
                    } else {
                        format!("{} · {}", req.project_name, t.tr("Remote", "远程")).into()
                    }
                } else if req.extra_folder {
                    format!("{} · {}", req.project_name, t.tr("Folder", "文件夹")).into()
                } else if !req.project_name.is_empty() {
                    req.project_name.clone().into()
                } else {
                    t.tr("This computer", "本机").into()
                };

                let cancelling = matches!(
                    self.live_bots.mutation_kind(),
                    Some(MutationKind::CancelRequest(id)) if id == &req.id
                );
                let confirming_this = self
                    .live_bots
                    .confirm_cancel_request
                    .as_ref()
                    .is_some_and(|(b, r)| b == &req.bot_id && r == &req.id);
                let bid_arm = req.bot_id.clone();
                let rid_arm = req.id.clone();
                let bid_confirm = req.bot_id.clone();
                let rid_confirm = req.id.clone();
                let sid_opt = req.session_id.clone();
                let is_inspected =
                    sid_opt.is_some() && self.live_bots.inspect_work_session_id == sid_opt;

                let confirm_banner = (confirming_this && req.can_cancel()).then(|| {
                    let prompt: SharedString = if t.zh {
                        format!(
                            "确认取消「{}」？此操作会中止该排队或执行中的任务。",
                            req.title
                        )
                        .into()
                    } else {
                        format!(
                            "Cancel \"{}\"? This stops the queued or running work item.",
                            req.title
                        )
                        .into()
                    };
                    row()
                        .w_full()
                        .flex_wrap()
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
                                .text_size(px(11.5))
                                .text_color(t.c("danger"))
                                .child(prompt),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        ("live-bot-work-cancel-keep", idx),
                                        None,
                                        t.tr("Keep", "保留"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.confirm_cancel_request = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        ("live-bot-work-cancel-confirm", idx),
                                        Some("Cancel01Icon"),
                                        if cancelling {
                                            t.tr("Cancelling…", "取消中…")
                                        } else {
                                            t.tr("Confirm cancel", "确认取消")
                                        },
                                        true,
                                        t,
                                    )
                                    .when(self.live_bots.is_mutating(), |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.cancel_live_bot_request(
                                                bid_confirm.clone(),
                                                rid_confirm.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        )
                });

                wrap = wrap.child(
                    surface_card(t)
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
                                        .gap(px(6.0))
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.live_bots.inspect_work_session_id =
                                                        Some(sid.clone());
                                                    this.live_bots.clear_history_view();
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when(req.can_cancel() && !confirming_this, |el| {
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
                                                .when(self.live_bots.is_mutating(), |b| {
                                                    b.opacity(0.55)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.live_bots.confirm_cancel_request =
                                                        Some((bid_arm.clone(), rid_arm.clone()));
                                                    cx.notify();
                                                })),
                                            )
                                        }),
                                ),
                        )
                        .when_some(confirm_banner, |el, banner| el.child(banner))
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
                        .when_some(req.summary.as_deref(), |el, sum| {
                            el.child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .line_height(px(17.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(sum.to_string()),
                            )
                        })
                        .when_some(req.error_kind.as_deref(), |el, err_kind| {
                            el.child(
                                row()
                                    .gap(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(t.c("danger"))
                                    .child(icon("Alert02Icon", 13.0, t.c("danger")))
                                    .child(request_error_kind_label(err_kind, t)),
                            )
                        }),
                );
            }
        }

        wrap
    }

    fn render_live_bot_overview_tab(&self, bot: &LiveBot, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let agent_name = self.live_bot_agent_label(&bot.agent_id);
        let model_line: SharedString = match (bot.model.as_deref(), bot.effort.as_deref()) {
            (Some(m), Some(e)) => format!("{agent_name} · {m} ({e})").into(),
            (Some(m), None) => format!("{agent_name} · {m}").into(),
            _ => agent_name.into(),
        };
        let chat_level_text = bot
            .chat_level
            .as_deref()
            .map(|l| grant_level_label(l, t))
            .unwrap_or_else(|| t.tr("Default", "跟随默认"));
        let limits_text: SharedString = bot
            .limits
            .summary(t)
            .map(SharedString::from)
            .unwrap_or_else(|| t.tr("Unlimited", "无限制").into());

        let mut grants_list = col().gap(px(6.0));
        if bot.project_grants.is_empty() {
            grants_list = grants_list.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                    "No local projects authorized yet. Edit the Bot to grant specific projects.",
                    "尚未授权本机项目，可点击「编辑」为它添加具体项目授权。",
                )),
            );
        } else {
            for grant in &bot.project_grants {
                grants_list = grants_list.child(
                    row()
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
                                ),
                        )
                        .child(pill_badge(
                            grant_level_label(&grant.level, t),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        )),
                );
            }
        }
        if bot.other_grant_count > 0 {
            grants_list = grants_list.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(if t.zh {
                        format!(
                            "另有 {} 项其他类型授权（如远程/文件夹/SSH/MCP）由主机安全保管，本页不暴露凭据与外部配置。",
                            bot.other_grant_count
                        )
                    } else {
                        format!(
                            "+{} other grants (remote/folder/SSH/MCP) managed by the host; credentials and channel configs stay hidden.",
                            bot.other_grant_count
                        )
                    }),
            );
        }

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

        col()
            .w_full()
            .gap(px(12.0))
            .child(
                surface_card(t)
                    .p(px(16.0))
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Configuration", "运行配置")),
                    )
                    .child(overview_kv_row(t.tr("Engine", "智能体"), model_line, t))
                    .child(overview_kv_row(
                        t.tr("Default chat level", "默认对话权限"),
                        chat_level_text.into(),
                        t,
                    ))
                    .child(overview_kv_row(t.tr("Limits", "运行限额"), limits_text, t)),
            )
            .child(
                surface_card(t)
                    .p(px(16.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Channels", "渠道")),
                    )
                    .child(self.render_bot_channels(bot, channels_list, cx)),
            )
            .child(
                surface_card(t)
                    .p(px(16.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Role (ROLE.md)", "职责 (ROLE.md)")),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(19.0))
                            .text_color(if bot.role_markdown.trim().is_empty() {
                                t.c("text-tertiary")
                            } else {
                                t.c("text-secondary")
                            })
                            .child(if bot.role_markdown.trim().is_empty() {
                                t.tr("No role instructions written yet.", "尚未填写职责说明。")
                                    .to_string()
                            } else {
                                bot.role_markdown.clone()
                            }),
                    ),
            )
            .child(
                surface_card(t)
                    .p(px(16.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Authorized local projects", "已授权的本机项目")),
                    )
                    .child(grants_list),
            )
    }

    fn render_live_bot_form(
        &self,
        editing_bot_id: Option<String>,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_edit = editing_bot_id.is_some();
        let name_val = self
            .live_bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let handle_val = self
            .live_bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed_name = name_val.trim();
        let trimmed_handle = handle_val.trim().to_ascii_lowercase();
        let handle_bad = !trimmed_handle.is_empty() && !is_valid_bot_handle(&trimmed_handle);
        let saving = self.live_bots.is_mutating();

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

        let selected_agent = self.live_bots.form.agent_id.clone();
        let has_agent = !selected_agent.is_empty() && selected_agent != "fake-agent";
        let can_submit = !trimmed_name.is_empty()
            && is_valid_bot_handle(&trimmed_handle)
            && has_agent
            && !saving;

        let local_projects: Vec<(String, String)> = self
            .live
            .as_ref()
            .map(|l| {
                l.projects
                    .iter()
                    .filter(|p| !p.missing)
                    .map(|p| (p.path.clone(), p.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let keeps_image_avatar = is_edit
            && !self.live_bots.form.palette_touched
            && self
                .live_bots
                .form
                .baseline
                .as_ref()
                .is_some_and(|b| b.has_image_avatar);
        let avatar_trigger = col()
            .id("live-bot-avatar-trigger")
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_bots.form.palette_open = !this.live_bots.form.palette_open;
                cx.notify();
            }))
            .child(bot_avatar_box(
                self.live_bots.form.palette,
                trimmed_name,
                54.0,
                t,
            ))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if keeps_image_avatar {
                        t.tr("Image (kept)", "图片（保留）")
                    } else {
                        t.tr("Color", "配色")
                    }),
            );

        let mut identity_inputs = col().flex_1().min_w_0().gap(px(8.0));
        if let Some(name_ent) = &self.live_bots.name_input {
            identity_inputs = identity_inputs.child(
                row()
                    .h(px(36.0))
                    .px(px(11.0))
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
                            .text_size(px(14.5))
                            .text_color(t.c("text-primary"))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if let Some(handle_ent) = &self.live_bots.handle_input {
            identity_inputs = identity_inputs.child(
                row()
                    .h(px(32.0))
                    .px(px(10.0))
                    .gap(px(3.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if handle_bad {
                        t.c("danger")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(t.c("bg-app"))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.live_bots.form.handle_touched = true;
                        }),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child("@"),
                    )
                    .child(
                        Input::new(handle_ent)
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
        if handle_bad {
            identity_inputs =
                identity_inputs.child(div().text_size(px(11.5)).text_color(t.c("danger")).child(
                    t.tr(
                        "A handle uses lowercase letters, digits, - and _",
                        "代号只能用小写字母、数字、- 和 _",
                    ),
                ));
        }

        let palette_picker = self.live_bots.form.palette_open.then(|| {
            row()
                .flex_wrap()
                .gap(px(6.0))
                .children(BotPalette::ALL.into_iter().enumerate().map(|(pi, pal)| {
                    let active = self.live_bots.form.palette == pal;
                    row()
                        .id(("live-bot-pal", pi))
                        .px(px(8.0))
                        .py(px(5.0))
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.form.palette = pal;
                            this.live_bots.form.palette_touched = true;
                            cx.notify();
                        }))
                        .child(bot_avatar_box(pal, trimmed_name, 20.0, t))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(pal.label(t)),
                        )
                }))
        });

        let mut agent_chips = row().flex_wrap().gap(px(6.0));
        if usable_agents.is_empty() {
            agent_chips = agent_chips.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("danger"))
                    .child(t.tr(
                        "No usable local agent detected yet.",
                        "这台电脑上暂未检测到可用于运行 Bot 的智能体。",
                    )),
            );
        } else {
            for (ai, (ag_id, ag_name)) in usable_agents.into_iter().enumerate() {
                let active = selected_agent == ag_id;
                let mark = host_live::mark(&ag_id);
                let ag_clone = ag_id.clone();
                agent_chips = agent_chips.child(
                    row()
                        .id(("live-bot-agent", ai))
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.form.agent_id = ag_clone.clone();
                            cx.notify();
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
        }

        let mut level_chips = row().flex_wrap().gap(px(6.0));
        if is_edit
            && !self.live_bots.form.chat_level_touched
            && self.live_bots.form.chat_level.is_none()
            && let Some(base) = self.live_bots.form.baseline.as_ref()
        {
            let kept_label: SharedString = match base.chat_level.as_deref() {
                Some(raw) => format!(
                    "{} ({})",
                    grant_level_label(raw, t),
                    t.tr("kept", "保留现状")
                )
                .into(),
                None => t
                    .tr("Inherit default (kept)", "跟随默认（保留现状）")
                    .into(),
            };
            level_chips = level_chips.child(pill_badge(
                kept_label,
                t.c("bg-selected"),
                t.c("text-primary"),
            ));
        }
        for (li, lvl) in SafeLevel::ALL.into_iter().enumerate() {
            level_chips = level_chips.child(
                chip_btn(
                    ("live-bot-chat-lvl", li),
                    lvl.label(t),
                    self.live_bots.form.chat_level == Some(lvl),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_bots.form.chat_level = Some(lvl);
                    this.live_bots.form.chat_level_touched = true;
                    cx.notify();
                })),
            );
        }

        let mut projects_col = col().gap(px(6.0));
        if local_projects.is_empty() {
            projects_col = projects_col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No registered projects on this computer yet.",
                        "这台电脑上还没有已注册的本地项目。",
                    )),
            );
        } else {
            for (pi, (proj_path, proj_name)) in local_projects.into_iter().enumerate() {
                let granted_level = self
                    .live_bots
                    .form
                    .project_grants
                    .iter()
                    .find(|(p, _)| p == &proj_path)
                    .map(|(_, lvl)| lvl.clone());
                let p_toggle = proj_path.clone();
                let p_cycle = proj_path.clone();
                projects_col = projects_col.child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(if granted_level.is_some() {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if granted_level.is_some() {
                            t.c("bg-selected")
                        } else {
                            t.c("bg-app")
                        })
                        .child(
                            row()
                                .id(("live-bot-proj-toggle", pi))
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(pos) = this
                                        .live_bots
                                        .form
                                        .project_grants
                                        .iter()
                                        .position(|(p, _)| p == &p_toggle)
                                    {
                                        this.live_bots.form.project_grants.remove(pos);
                                    } else {
                                        // Safe default: read-only, never full access.
                                        this.live_bots.form.project_grants.push((
                                            p_toggle.clone(),
                                            FormGrantLevel::Safe(SafeLevel::Read),
                                        ));
                                    }
                                    cx.notify();
                                }))
                                .child(kettu_checkbox(granted_level.is_some(), t))
                                .child(icon("FolderMark", 13.5, t.c("icon-default")))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .child(proj_name),
                                ),
                        )
                        .when_some(granted_level, |el, lvl| {
                            el.child(
                                chip_btn(("live-bot-proj-lvl", pi), lvl.label(t), true, t)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(entry) = this
                                            .live_bots
                                            .form
                                            .project_grants
                                            .iter_mut()
                                            .find(|(p, _)| p == &p_cycle)
                                        {
                                            entry.1 = entry.1.cycle_safe();
                                            cx.notify();
                                        }
                                    })),
                            )
                        }),
                );
            }
        }

        let mut card = surface_card(t)
            .p(px(18.0))
            .gap(px(16.0))
            .child(
                row()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .when(narrow, |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-form-back",
                                        Some("ArrowLeft01Icon"),
                                        t.tr("Back", "返回"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_bots.mode = LiveBotMode::Browse;
                                            this.live_bots.narrow_detail_open = false;
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .child(
                                div()
                                    .font_family("Manrope")
                                    .text_size(px(17.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(if is_edit {
                                        t.tr("Edit Bot", "编辑 Bot")
                                    } else {
                                        t.tr("New Bot", "新建 Bot")
                                    }),
                            ),
                    )
                    .child(pill_badge(
                        t.tr("This computer", "本机"),
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    )),
            )
            .child(
                row()
                    .items_start()
                    .gap(px(14.0))
                    .child(avatar_trigger)
                    .child(identity_inputs),
            )
            .when_some(palette_picker, |el, picker| el.child(picker))
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Agent engine", "智能体引擎")),
                    )
                    .child(agent_chips),
            )
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Default chat permission", "默认对话权限")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Defaults to Read only. Full access is never enabled by default.",
                                "默认为只读；不会默认授予完全访问权限。",
                            )),
                    )
                    .child(level_chips),
            );

        if let Some(role_ent) = &self.live_bots.role_input {
            card = card.child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Role (ROLE.md)", "职责 (ROLE.md)")),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .child(
                                Textarea::new(role_ent)
                                    .appearance(false)
                                    .bordered(false)
                                    .w_full()
                                    .min_h(px(90.0))
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary")),
                            ),
                    ),
            );
        }

        card = card
            .child(
                col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Local project grants", "本机项目授权")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Click a project to grant Read only, then click its badge to adjust between Read only, Read-write files, and Read-write + commands.",
                                "勾选项目默认授予只读，点击右侧权限标签可在只读 / 读写文件 / 读写 + 命令间切换。",
                            )),
                    )
                    .child(projects_col),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            "live-bot-form-cancel",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.mode = LiveBotMode::Browse;
                            this.live_bots.action_error = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-bot-form-submit",
                            Some("Tick02Icon"),
                            if saving {
                                t.tr("Saving…", "保存中…")
                            } else if is_edit {
                                t.tr("Save changes", "保存修改")
                            } else {
                                t.tr("Create Bot", "创建 Bot")
                            },
                            can_submit,
                            t,
                        )
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                        .when(!can_submit, |el| el.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit_live_bot_form(cx);
                        })),
                    ),
            );

        card
    }

    fn live_bot_agent_label(&self, agent_id: &str) -> String {
        if let Some(live) = self.live.as_ref()
            && let Some(found) = live.agents().iter().find(|a| a.id == agent_id)
        {
            return found.name.clone();
        }
        agent_id.to_string()
    }
}

fn overview_kv_row(label: &'static str, value: SharedString, t: Theme) -> Div {
    row()
        .justify_between()
        .flex_wrap()
        .gap(px(8.0))
        .py(px(6.0))
        .border_t_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(label),
        )
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(value),
        )
}

fn bot_status_colors(status: &str, paused: bool, t: Theme) -> (gpui::Hsla, gpui::Hsla, gpui::Hsla) {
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

fn request_status_colors(status: &str, t: Theme) -> (gpui::Hsla, gpui::Hsla) {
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

fn session_status_label(status: &str, t: Theme) -> &'static str {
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
