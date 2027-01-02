//! Live Bot Chat tab: multi-chat switcher (with cursor paging), rename, default, archive/restore,
//! permanent delete confirmation (matching upstream `BotChatDeleteDialog`), per-chat permission
//! level (`read`/`write`/`commands`/`full`), empty-chat start overrides, and live transcript.
use gpui::{Div, ExternalPaths, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{input::Input, tooltip::Tooltip};

use crate::{
    Workbench,
    bots_live::{
        BotChatAttachmentKind, BotLevel, ChatComposerTrigger, LiveBot, MutationKind,
        active_bot_chat_trigger, bot_chat_ceiling, bot_mode_allowed_by_ceiling, bots_error_label,
        grant_level_label, is_bot_session_active,
    },
    host::live::{self as host_live, Availability},
    pages::kit::{action_btn, chip_btn, pill_badge, surface_card},
    sidebar::agent_mark_color,
    ui::{col, icon, row},
};

use super::session_status_label;

impl Workbench {
    pub(super) fn render_live_bot_chat_tab(
        &self,
        bot: &LiveBot,
        narrow: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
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

        let selected = active_chats
            .iter()
            .position(|chat| Some(chat.id.as_str()) == active_chat_id);
        let tabs = window.use_keyed_state("live-bot-tabs", cx, |_, _| {
            (gpui::ScrollHandle::new(), None)
        });
        let scroll = tabs.update(cx, |(scroll, last), _| {
            let current = (
                bot.id.clone(),
                selected,
                active_chats.len(),
                window.viewport_size().width,
            );
            if last.as_ref() != Some(&current) {
                if let Some(index) = selected {
                    scroll.scroll_to_item(index);
                }
                *last = Some(current);
            }
            scroll.clone()
        });
        let mut chat_strip = row()
            .id("live-bot-chat-tabs")
            .role(gpui::Role::TabList)
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(2.))
            .px(px(3.))
            .overflow_x_scroll()
            .track_scroll(&scroll);
        for (ci, chat) in active_chats.iter().enumerate() {
            let cid = chat.id.clone();
            let is_active = active_chat_id == Some(chat.id.as_str());
            let is_channel = chat.kind == "channel";
            let mut label = if !chat.title.is_empty() {
                chat.title.clone()
            } else if is_channel {
                t.tr("Channel chat", "渠道对话").to_string()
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
            let tip = if let Some(level) = chat.level.as_deref() {
                format!("{label} · {}", grant_level_label(level, t))
            } else {
                label.clone()
            };
            let chip = row()
                .id(("live-bot-chat-chip", ci))
                .role(gpui::Role::Tab)
                .aria_selected(is_active)
                .aria_label(tip.clone())
                .focusable()
                .tab_stop(true)
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .min_w(px(76.))
                .max_w(px(if narrow { 156. } else { 204. }))
                .rounded(px(8.))
                .text_size(px(t.ui))
                .text_color(t.c("text-secondary"))
                .cursor_pointer()
                .when(is_active, |d| {
                    d.bg(t.c("bg-selected"))
                        .text_color(t.c("text-primary"))
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(!is_active, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .when(is_channel, |d| {
                    d.child(icon("Message01Icon", 14., t.c("info")))
                })
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_live_bot_chat(cid.clone(), window, cx);
                }));
            chat_strip = chat_strip.child(chip);
        }

        if let Some(cursor) = bot.chat_page.as_ref().and_then(|p| p.open_before.clone()) {
            let bid_more = bot.id.clone();
            chat_strip = chat_strip.child(
                action_btn(
                    "live-bot-chats-more",
                    Some("ArrowDown01Icon"),
                    if self.live_bots.is_loading_more_chats() {
                        t.tr("Loading…", "加载中…")
                    } else {
                        t.tr("Load older", "加载更早")
                    },
                    false,
                    t,
                )
                .when(self.live_bots.is_loading_more_chats(), |el| {
                    el.opacity(0.55)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.load_more_live_bot_chats(bid_more.clone(), false, cursor.clone(), cx);
                })),
            );
        }

        let mut chat_strip = row()
            .w_full()
            .h(px(40.))
            .flex_none()
            .min_w_0()
            .gap(px(6.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(chat_strip)
            .when_some(self.bot_terminal_button(), |strip, state| {
                let id = state.row;
                let label = if state.password {
                    t.tr("Terminal · Password", "终端 · 需输入密码")
                } else {
                    t.tr("Terminal", "终端")
                };
                let hint = if state.open {
                    t.tr(
                        "Hide terminal (keep tabs running)",
                        "收起终端（标签页保持后台运行）",
                    )
                } else {
                    t.tr("Open terminal", "打开终端")
                };
                let color = t.c(if state.password {
                    "warning"
                } else {
                    "text-secondary"
                });
                strip.child(
                    row()
                        .id(("bot-terminal-toggle", id))
                        .role(gpui::Role::Button)
                        .tab_stop(true)
                        .aria_label(format!("{label} · {hint}"))
                        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
                        .flex_none()
                        .h(px(28.))
                        .px(px(7.))
                        .gap(px(5.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(color)
                        .when(state.open, |el| el.bg(t.c("bg-selected")))
                        .hover(|el| el.bg(t.c("bg-hover")))
                        .when(state.password, |el| {
                            el.child(div().size(px(7.)).rounded_full().bg(color))
                        })
                        .when(!state.password && state.running, |el| {
                            el.child(crate::sidebar::render_turn_dots(
                                ("bot-terminal-running", id),
                                t,
                            ))
                        })
                        .when(!state.password && !state.running, |el| {
                            el.child(icon("ComputerTerminal01Icon", 15., color))
                        })
                        .when(!narrow, |el| el.child(label))
                        .when(state.count > 1, |el| el.child(state.count.to_string()))
                        .when(state.activity, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(t.c("accent")))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_bot_terminal(id, cx);
                        })),
                )
            })
            .when(bot.external_can_start_chat(), |el| {
                el.child(
                    action_btn(
                        "live-bot-new-chat",
                        Some("Add01Icon"),
                        if creating_chat {
                            t.tr("Opening…", "创建中…")
                        } else if narrow {
                            ""
                        } else {
                            t.tr("New chat", "新对话")
                        },
                        false,
                        t,
                    )
                    .flex_none()
                    .aria_label(t.tr("New chat", "新对话"))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t.tr("New chat", "新对话")).build(window, cx)
                    })
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_live_bot_new_chat(bot_id_new.clone(), cx);
                    })),
                )
            });

        let archived_total = bot
            .chat_page
            .as_ref()
            .map(|p| p.archived_total)
            .unwrap_or(archived_chats.len())
            .max(archived_chats.len());
        if archived_total > 0 {
            let show_archived = self.live_bots.show_archived_chats || active_is_archived;
            let arch_label: SharedString = if t.zh {
                format!("已归档 ({archived_total})").into()
            } else {
                format!("Archived ({archived_total})").into()
            };
            chat_strip = chat_strip.child(
                chip_btn(
                    "live-bot-archived-toggle",
                    if narrow {
                        archived_total.to_string().into()
                    } else {
                        arch_label.clone()
                    },
                    show_archived,
                    t,
                )
                .flex_none()
                .aria_label(arch_label.clone())
                .tooltip(move |window, cx| Tooltip::new(arch_label.clone()).build(window, cx))
                .when(narrow, |el| {
                    el.child(icon("Archive02Icon", 13., t.c("text-secondary")))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_bots.show_archived_chats = !this.live_bots.show_archived_chats;
                    cx.notify();
                })),
            );
        }

        let archived_strip = ((self.live_bots.show_archived_chats || active_is_archived)
            && (!archived_chats.is_empty()
                || bot
                    .chat_page
                    .as_ref()
                    .and_then(|p| p.archived_before.as_ref())
                    .is_some()))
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
            if let Some(cursor) = bot
                .chat_page
                .as_ref()
                .and_then(|p| p.archived_before.clone())
            {
                let bid_more = bot.id.clone();
                chips = chips.child(
                    action_btn(
                        "live-bot-archived-more",
                        Some("ArrowDown01Icon"),
                        if self.live_bots.is_loading_more_chats() {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Load older", "加载更早")
                        },
                        false,
                        t,
                    )
                    .when(self.live_bots.is_loading_more_chats(), |el| {
                        el.opacity(0.55)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.load_more_live_bot_chats(bid_more.clone(), true, cursor.clone(), cx);
                    })),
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
            let confirming_delete_this = self
                .live_bots
                .confirm_delete_chat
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
            let deleting = matches!(
                self.live_bots.mutation_kind(),
                Some(MutationKind::DeleteChat { bot_id, chat_id })
                    if bot_id == &bot.id && chat_id == &chat.id
            );
            let is_channel_chat = chat.kind == "channel";
            let open_total = bot
                .chat_page
                .as_ref()
                .map(|p| p.open_total)
                .unwrap_or(active_chats.len())
                .max(active_chats.len());
            let can_archive = !chat.archived && (chat.session_id.is_some() || open_total > 1);
            let current_title = if !chat.title.is_empty() {
                chat.title.clone()
            } else if is_channel_chat {
                t.tr("Channel chat", "渠道对话").to_string()
            } else if chat.is_default || chat.kind == "main" {
                t.tr("Main chat", "主对话").to_string()
            } else {
                String::new()
            };

            let mut left_meta = row().flex_wrap().gap(px(6.0)).child(if chat.archived {
                pill_badge(
                    t.tr("Archived · Read-only", "已归档 · 只读"),
                    t.c("bg-subtle"),
                    t.c("text-secondary"),
                )
            } else if is_channel_chat {
                pill_badge(
                    t.tr("Channel chat · Oinas-internal replies", "渠道对话 · 仅留在 Oinas"),
                    t.c("info-tint"),
                    t.c("info"),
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
            });

            if !chat.archived && !is_channel_chat {
                let effective_lvl = chat
                    .level
                    .as_deref()
                    .or(bot.chat_level.as_deref())
                    .and_then(BotLevel::try_from_wire);
                for (li, lvl) in BotLevel::ALL.into_iter().enumerate() {
                    let selected = effective_lvl == Some(lvl);
                    let bid_lvl = bid.clone();
                    let cid_lvl = cid.clone();
                    left_meta = left_meta.child(
                        chip_btn(("live-bot-chat-level", li), lvl.short_label(t), selected, t)
                            .when(selected && lvl == BotLevel::Full, |el| {
                                el.border_color(t.c("warning")).text_color(t.c("warning"))
                            })
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_live_bot_chat_level(
                                    bid_lvl.clone(),
                                    cid_lvl.clone(),
                                    lvl,
                                    cx,
                                );
                            })),
                    );
                }
            }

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
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_rename_live_bot_chat(
                                bid_ren.clone(),
                                cid_ren.clone(),
                                cur_title.clone(),
                                window,
                                cx,
                            );
                        })),
                    );
                }
            } else {
                if !is_channel_chat && (chat.is_default || chat.kind == "main") && chat.session_id.is_some() {
                    let bid_reset = bid.clone();
                    let resetting = matches!(
                        self.live_bots.mutation_kind(),
                        Some(MutationKind::ResetMain(id)) if id == &bot.id
                    );
                    actions = actions.child(
                        action_btn(
                            "live-bot-chat-reset-main",
                            Some("ArrowReloadHorizontalIcon"),
                            if resetting {
                                t.tr("Resetting…", "重置中…")
                            } else {
                                t.tr("Reset main", "重置主会话")
                            },
                            false,
                            t,
                        )
                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.reset_live_bot_main_chat(bid_reset.clone(), cx);
                        })),
                    );
                }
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
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_rename_live_bot_chat(
                                bid_ren.clone(),
                                cid_ren.clone(),
                                cur_title.clone(),
                                window,
                                cx,
                            );
                        })),
                    );
                }
                if !is_channel_chat && !chat.is_default {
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
                    let is_empty_chat_btn = chat.session_id.is_none();
                    actions = actions.child(
                        action_btn(
                            "live-bot-chat-archive",
                            Some(if is_empty_chat_btn {
                                "Cancel01Icon"
                            } else {
                                "Archive01Icon"
                            }),
                            if archiving {
                                if is_empty_chat_btn {
                                    t.tr("Closing…", "关闭中…")
                                } else {
                                    t.tr("Archiving…", "归档中…")
                                }
                            } else if is_empty_chat_btn {
                                t.tr("Close", "关闭")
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

            // Upstream `bot-menu-model.ts`: blank chats (`!archived && session_id.is_none()`) only
            // offer direct Close (host deletes empty chat, no delete confirmation dialog).
            if !confirming_delete_this && (chat.archived || chat.session_id.is_some()) {
                let bid_del = bid.clone();
                let cid_del = cid.clone();
                actions = actions.child(
                    action_btn(
                        "live-bot-chat-delete",
                        Some("Delete02Icon"),
                        t.tr("Delete", "删除"),
                        false,
                        t,
                    )
                    .text_color(t.c("danger"))
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_bots.confirm_delete_chat =
                            Some((bid_del.clone(), cid_del.clone()));
                        cx.notify();
                    })),
                );
            }

            let bar = row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(left_meta)
                .child(actions);

            let rename_row = renaming_this.then(|| {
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

            // Upstream `BotChatDeleteDialog` confirmation: warns delete is permanent, notes Bot &
            // work sessions stay, and offers "Archive instead" for non-archived chats.
            let delete_chat_confirm = confirming_delete_this.then(|| {
                let title_disp = if current_title.is_empty() {
                    t.tr("Untitled chat", "未命名对话").to_string()
                } else {
                    current_title.clone()
                };
                let bid_arch = bid.clone();
                let cid_arch = cid.clone();
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .bg(t.c("danger-tint"))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("Alert02Icon", 14.0, t.c("danger")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("danger"))
                                    .child(if t.zh {
                                        format!("永久删除对话「{title_disp}」？")
                                    } else {
                                        format!("Delete \"{title_disp}\"?")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(if t.zh {
                                format!(
                                    "对话记录将永久移除，无法恢复。「{}」本体、它的记忆空间以及工作会话都会保留。",
                                    bot.name
                                )
                            } else {
                                format!(
                                    "This chat will be permanently deleted. {} itself, its memory, and project work sessions stay intact.",
                                    bot.name
                                )
                            }),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(div().when(!chat.archived && can_archive, |el| {
                                el.child(
                                    action_btn(
                                        "live-bot-chat-del-instead-arch",
                                        Some("Archive01Icon"),
                                        t.tr("Archive instead", "改为归档"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_bots.confirm_delete_chat = None;
                                        this.archive_live_bot_chat(
                                            bid_arch.clone(),
                                            cid_arch.clone(),
                                            cx,
                                        );
                                    })),
                                )
                            }))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        action_btn(
                                            "live-bot-chat-del-cancel",
                                            None,
                                            t.tr("Cancel", "取消"),
                                            false,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.live_bots.confirm_delete_chat = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        action_btn(
                                            "live-bot-chat-del-confirm",
                                            Some("Delete02Icon"),
                                            if deleting {
                                                t.tr("Deleting…", "删除中…")
                                            } else {
                                                t.tr("Delete", "确认删除")
                                            },
                                            true,
                                            t,
                                        )
                                        .bg(t.c("danger"))
                                        .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_delete_live_bot_chat(cx);
                                        })),
                                    ),
                            ),
                    )
            });

            col()
                .w_full()
                .gap(px(8.0))
                .child(bar)
                .when_some(rename_row, |el, r| el.child(r))
                .when_some(delete_chat_confirm, |el, d| el.child(d))
        });

        let channel_notice = active_chat
            .filter(|c| c.kind == "channel" && !c.archived)
            .map(|c| {
                let intro: SharedString = if !c.channel_direct {
                    let group_name = c
                        .channel_title
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or_else(|| (!c.title.is_empty()).then_some(c.title.as_str()))
                        .unwrap_or("Group");
                    if t.zh {
                        format!(
                            "群聊「{group_name}」· 在这里发送的消息与回答仅留在 Oinas 内部用于跟进讨论，不会主动对外发送到外部渠道群聊。"
                        )
                        .into()
                    } else {
                        format!(
                            "Group \"{group_name}\" · Messages sent here stay inside Oinas for private follow-up and are never posted out to the external channel."
                        )
                        .into()
                    }
                } else {
                    t.tr(
                        "Messages sent here stay inside Oinas for private follow-up and are never posted out to the external channel.",
                        "在这里发送的消息与回答仅留在 Oinas 内部用于跟进讨论，不会主动对外发送到外部渠道群聊。",
                    )
                    .into()
                };
                row()
                    .w_full()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-subtle"))
                    .child(icon("Message01Icon", 13.5, t.c("info")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(intro),
                    )
            });

        let is_empty_chat = active_session_id.is_none() && !active_is_archived;
        if is_empty_chat
            && !bot.paused
            && bot.relocated_to.is_none()
            && !self.is_live_bot_home_offline()
        {
            let bid_auto = bot.id.clone();
            let cid_auto = active_chat_id.map(str::to_owned);
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    this.ensure_auto_prepared_live_bot_chat(bid_auto, cid_auto, cx);
                });
            });
        }
        let transcript_card = if is_empty_chat {
            self.render_live_empty_chat_card(bot, cx)
        } else {
            self.render_live_transcript_card(
                &bot.id,
                active_session_id,
                false,
                active_is_archived,
                cx,
            )
        };

        let bottom_area = if self.is_live_bot_home_offline() {
            surface_card(t).p(px(12.0)).child(
                row()
                    .gap(px(8.0))
                    .child(icon("Alert02Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This Bot's home computer is offline. Reconnect or take over on this computer to send messages.",
                                "此 Bot 所属的远端电脑已离线，重新连接或在本机接管后才能发送消息。",
                            )),
                    ),
            )
            .into_any_element()
        } else if bot.relocated_to.is_some() {
            surface_card(t).p(px(12.0)).child(
                row()
                    .gap(px(8.0))
                    .child(icon("ComputerIcon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This Bot moved to another computer. This local copy is read-only and takes no new messages.",
                                "此 Bot 已迁移到其他电脑，本机副本仅作只读查看，不再接收新消息。",
                            )),
                    ),
            )
            .into_any_element()
        } else if let Some(chat) = active_chat.filter(|c| c.archived) {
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
            .into_any_element()
        } else {
            let chat_text = self
                .live_bots
                .chat_input
                .as_ref()
                .map(|e| e.read(cx).value().to_string())
                .unwrap_or_default();
            let attachments = self.live_bots.current_chat_attachments();
            let stashes = self.live_bots.current_chat_stashes();
            let chat_text_empty = chat_text.trim().is_empty();
            let has_draft_content = !chat_text_empty || !attachments.is_empty();
            let can_send =
                !bot.paused && !sending && !self.live_bots.is_mutating() && has_draft_content;
            let active_turn = active_session_id.is_some()
                && self.live_bots.history_session_id.as_deref() == active_session_id
                && is_bot_session_active(self.live_bots.history_status.as_deref());
            let stopping = matches!(
                self.live_bots.mutation_kind(),
                Some(MutationKind::CancelChat { bot_id: id, .. }) if id == &bot.id
            );

            let completion_bar = self.render_bot_chat_completions(bot, &chat_text, cx);

            let attachments_bar = (!attachments.is_empty()).then(|| {
                let mut chips = row().flex_wrap().gap(px(5.0));
                for (ai, att) in attachments.iter().enumerate() {
                    let glyph = match att.kind {
                        BotChatAttachmentKind::Picture => "Image01Icon",
                        BotChatAttachmentKind::Folder => "Folder01Icon",
                        BotChatAttachmentKind::File => "File01Icon",
                    };
                    let att_id = att.id;
                    chips = chips.child(
                        row()
                            .id(("live-bot-draft-att", ai))
                            .gap(px(5.0))
                            .px(px(8.0))
                            .py(px(3.5))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-app"))
                            .child(icon(glyph, 12.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(att.name.clone()),
                            )
                            .child(
                                div()
                                    .id(("live-bot-draft-att-rm", ai))
                                    .cursor_pointer()
                                    .child(icon("Cancel01Icon", 11.0, t.c("text-tertiary")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_live_bot_chat_attachment(att_id, cx);
                                    })),
                            ),
                    );
                }
                chips
            });

            let stash_tray = (self.live_bots.chat_stash_open && !stashes.is_empty()).then(|| {
                let mut list = col().w_full().gap(px(5.0));
                for (si, item) in stashes.iter().enumerate() {
                    let sid = item.id;
                    let preview: SharedString = if !item.text.trim().is_empty() {
                        let snippet: String = item
                            .text
                            .trim()
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(72)
                            .collect();
                        if item.attachments.is_empty() {
                            snippet.into()
                        } else if t.zh {
                            format!("{snippet} · {} 个附件", item.attachments.len()).into()
                        } else {
                            format!("{snippet} · {} attachments", item.attachments.len()).into()
                        }
                    } else if t.zh {
                        format!("{} 个暂存附件", item.attachments.len()).into()
                    } else {
                        format!("{} stashed attachments", item.attachments.len()).into()
                    };
                    list = list.child(
                        row()
                            .id(("live-bot-stash-item", si))
                            .w_full()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-surface"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(preview),
                            )
                            .child(
                                row()
                                    .gap(px(4.0))
                                    .child(
                                        chip_btn(
                                            ("live-bot-stash-restore", si),
                                            t.tr("Restore", "恢复"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.restore_live_bot_stash(sid, window, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        chip_btn(
                                            ("live-bot-stash-del", si),
                                            t.tr("Delete", "删除"),
                                            false,
                                            t,
                                        )
                                        .text_color(t.c("danger"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.remove_live_bot_stash(sid, cx);
                                            }),
                                        ),
                                    ),
                            ),
                    );
                }
                col()
                    .w_full()
                    .p(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .gap(px(5.0))
                                    .child(icon("ArchiveArrowDownIcon", 12.5, t.c("text-tertiary")))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-tertiary"))
                                            .child(if t.zh {
                                                format!("暂存草稿 ({})", stashes.len())
                                            } else {
                                                format!("Prompt stash ({})", stashes.len())
                                            }),
                                    ),
                            )
                            .child(
                                chip_btn(
                                    "live-bot-stash-clear",
                                    t.tr("Clear all", "清空"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.clear_live_bot_stashes(cx);
                                    },
                                )),
                            ),
                    )
                    .child(list)
            });

            let composer_tools = row()
                .flex_wrap()
                .justify_between()
                .gap(px(6.0))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(5.0))
                        .child(
                            action_btn(
                                "live-bot-attach-files",
                                Some("Attachment01Icon"),
                                t.tr("Attach file", "添加文件"),
                                false,
                                t,
                            )
                            .when(bot.paused, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pick_live_bot_chat_attachments(false, cx);
                            })),
                        )
                        .child(
                            action_btn(
                                "live-bot-attach-folders",
                                Some("Folder01Icon"),
                                t.tr("Attach folder", "添加文件夹"),
                                false,
                                t,
                            )
                            .when(bot.paused, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pick_live_bot_chat_attachments(true, cx);
                            })),
                        )
                        .child(
                            action_btn(
                                "live-bot-paste-image",
                                Some("Image01Icon"),
                                t.tr("Paste image", "粘贴图片"),
                                false,
                                t,
                            )
                            .when(bot.paused, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.paste_live_bot_chat_clipboard(cx);
                            })),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(5.0))
                        .when(has_draft_content, |el| {
                            el.child(
                                action_btn(
                                    "live-bot-stash-now",
                                    Some("ArchiveArrowDownIcon"),
                                    t.tr("Stash", "暂存草稿"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.stash_current_live_bot_draft(window, cx);
                                    },
                                )),
                            )
                        })
                        .when(!stashes.is_empty(), |el| {
                            let label: SharedString = if t.zh {
                                format!("暂存 ({})", stashes.len()).into()
                            } else {
                                format!("Stash ({})", stashes.len()).into()
                            };
                            el.child(
                                chip_btn(
                                    "live-bot-stash-toggle",
                                    label,
                                    self.live_bots.chat_stash_open,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.chat_stash_open =
                                            !this.live_bots.chat_stash_open;
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                );

            let mut composer = surface_card(t)
                .id("live-bot-chat-composer")
                .p(px(12.0))
                .gap(px(8.0))
                .drag_over::<ExternalPaths>(move |s, _, _, _| {
                    s.border_color(t.c("focus")).bg(t.c("control-on-tint"))
                })
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.attach_live_bot_chat_paths(paths.paths().to_vec(), cx);
                }))
                .when_some(stash_tray, |el, tray| el.child(tray))
                .when_some(attachments_bar, |el, bar| el.child(bar))
                .when_some(completion_bar, |el, bar| el.child(bar));
            if let Some(chat_ent) = &self.live_bots.chat_input {
                let stop_btn = active_turn.then(|| {
                    let bid_stop = bot.id.clone();
                    let sid_stop = active_session_id.unwrap_or_default().to_string();
                    action_btn(
                        "live-bot-stop-chat",
                        Some("Cancel01Icon"),
                        if stopping {
                            t.tr("Stopping…", "停止中…")
                        } else {
                            t.tr("Stop", "停止")
                        },
                        false,
                        t,
                    )
                    .text_color(t.c("danger"))
                    .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cancel_live_bot_chat(bid_stop.clone(), sid_stop.clone(), cx);
                    }))
                });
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
                        .when_some(stop_btn, |el, btn| el.child(btn))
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
            composer = composer.child(composer_tools);
            if is_empty_chat {
                composer = composer.child(self.render_empty_chat_start_bar(
                    bot,
                    active_chat,
                    active_chat_id.map(str::to_owned),
                    cx,
                ));
            }
            composer.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if active_chat.is_some_and(|c| c.kind == "channel") {
                        t.tr(
                            "Replies in this channel chat remain local to Oinas. Drop files or paste images above.",
                            "此渠道对话中的发言仅保留在 Oinas 内部，支持拖拽文件、粘贴图片与暂存草稿。",
                        )
                    } else {
                        t.tr(
                            "Drop files, paste images, or stash drafts per chat. Press Enter or click Send.",
                            "支持拖拽文件、粘贴图片与按对话暂存草稿，按回车或点击发送。",
                        )
                    }),
            )
            .into_any_element()
        };

        col()
            .w_full()
            .gap(px(10.0))
            .child(chat_strip)
            .when_some(archived_strip, |el, strip| el.child(strip))
            .when_some(chat_controls, |el, ctrl| el.child(ctrl))
            .when_some(channel_notice, |el, note| el.child(note))
            .child(transcript_card)
            .child(bottom_area)
    }

    fn render_live_empty_chat_card(&self, bot: &LiveBot, _cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let excerpt: SharedString = if !bot.description.is_empty() {
            bot.description.clone().into()
        } else if !bot.role_markdown.trim().is_empty() {
            bot.role_markdown
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .trim_start_matches('#')
                .trim()
                .chars()
                .take(160)
                .collect::<String>()
                .into()
        } else {
            t.tr(
                "Type below to start a conversation with this Bot.",
                "在下方输入内容，即可向这个 Bot 发起对话。",
            )
            .into()
        };

        surface_card(t)
            .items_center()
            .px(px(24.0))
            .py(px(28.0))
            .gap(px(8.0))
            .child(self.render_live_bot_avatar(bot, 52.0))
            .child(
                div()
                    .font_family("Manrope")
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(bot.name.clone()),
            )
            .child(
                div()
                    .max_w(px(460.0))
                    .whitespace_normal()
                    .text_center()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("text-secondary"))
                    .child(excerpt),
            )
    }

    fn render_empty_chat_start_bar(
        &self,
        bot: &LiveBot,
        active_chat: Option<&crate::bots_live::LiveBotChat>,
        active_chat_id: Option<String>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let active_agent = self
            .live_bots
            .chat_start_agent
            .as_deref()
            .unwrap_or(&bot.agent_id);
        let active_model = self
            .live_bots
            .chat_start_model
            .as_deref()
            .or(bot.model.as_deref());
        let active_effort = self
            .live_bots
            .chat_start_effort
            .as_deref()
            .or(bot.effort.as_deref());
        let active_mode = self.live_bots.chat_start_mode.as_deref();
        let ceiling = bot_chat_ceiling(active_chat);
        let agent_name = self.live_bot_agent_label(active_agent);
        let mark = host_live::mark(active_agent);
        let base_label = match (active_model, active_effort) {
            (Some(m), Some(e)) => format!("{agent_name} · {m} ({e})"),
            (Some(m), None) => format!("{agent_name} · {m}"),
            _ => agent_name,
        };
        let label: SharedString = match active_mode {
            Some(mode) => format!("{base_label} · {mode}").into(),
            None => base_label.into(),
        };
        let is_prepared = self.live_bots.prepared_bot_id.as_deref() == Some(bot.id.as_str())
            && self.live_bots.prepared_id.is_some();
        let bid_prep = bot.id.clone();
        let cid_prep = active_chat_id.clone();
        let bid_cmds = bot.id.clone();

        let mut wrap = col().gap(px(6.0)).child(
            row()
                .flex_wrap()
                .gap(px(6.0))
                .child(
                    row()
                        .id("live-bot-start-override-toggle")
                        .h(px(24.0))
                        .px(px(8.0))
                        .gap(px(5.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.chat_start_open = !this.live_bots.chat_start_open;
                            cx.notify();
                        }))
                        .child(icon(mark, 12.0, agent_mark_color(mark, t)))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(label),
                        )
                        .child(icon("ArrowDown01Icon", 11.0, t.c("text-tertiary"))),
                )
                .child(
                    chip_btn(
                        "live-bot-prepare-chat",
                        if is_prepared {
                            t.tr("Warmed", "已预热")
                        } else {
                            t.tr("Pre-warm", "预热会话")
                        },
                        is_prepared,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.prepare_live_bot_blank_chat(
                            bid_prep.clone(),
                            cid_prep.clone(),
                            is_prepared,
                            cx,
                        );
                    })),
                )
                .child(
                    chip_btn(
                        "live-bot-list-commands",
                        t.tr("Commands", "斜杠命令"),
                        !self.live_bots.prepared_commands.is_empty(),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.refresh_live_bot_commands(bid_cmds.clone(), cx);
                    })),
                )
                .when(
                    self.live_bots.chat_start_agent.is_some()
                        || self.live_bots.chat_start_model.is_some()
                        || self.live_bots.chat_start_effort.is_some()
                        || self.live_bots.chat_start_mode.is_some(),
                    |el| {
                        el.child(
                            chip_btn(
                                "live-bot-start-override-reset",
                                t.tr("Use Bot default", "恢复 Bot 默认"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.chat_start_agent = None;
                                this.live_bots.chat_start_model = None;
                                this.live_bots.chat_start_effort = None;
                                this.live_bots.chat_start_mode = None;
                                this.discard_live_bot_prepared(cx);
                                cx.notify();
                            })),
                        )
                    },
                ),
        );

        if !self.live_bots.prepared_commands.is_empty() {
            let mut cmd_row = row().flex_wrap().gap(px(5.0));
            for (ci, cmd) in self.live_bots.prepared_commands.iter().take(12).enumerate() {
                let insert_text = format!("/{} ", cmd.name);
                cmd_row = cmd_row.child(
                    chip_btn(
                        ("live-bot-slash-cmd", ci),
                        format!("/{}", cmd.name),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(inp) = this.live_bots.chat_input.clone() {
                            inp.update(cx, |st, cx| st.set_value(insert_text.clone(), window, cx));
                        }
                        cx.notify();
                    })),
                );
            }
            wrap = wrap.child(cmd_row);
        }

        if self.live_bots.chat_start_open {
            let agents: Vec<(String, String)> = self
                .live
                .as_ref()
                .map(|l| {
                    l.agents()
                        .iter()
                        .filter(|a| {
                            a.id != "fake-agent"
                                && matches!(
                                    a.state,
                                    Availability::Available | Availability::Unchecked
                                )
                        })
                        .map(|a| (a.id.clone(), a.name.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let mut agent_row = row().flex_wrap().gap(px(5.0));
            for (ai, (ag_id, ag_name)) in agents.into_iter().enumerate() {
                let sel = active_agent == ag_id;
                let ag_clone = ag_id.clone();
                let bot_ag = bot.agent_id.clone();
                agent_row = agent_row.child(
                    chip_btn(("live-bot-start-ag", ai), ag_name, sel, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.live_bots.chat_start_agent =
                                (ag_clone != bot_ag).then(|| ag_clone.clone());
                            this.live_bots.chat_start_model = None;
                            this.live_bots.chat_start_effort = None;
                            this.live_bots.chat_start_mode = None;
                            this.discard_live_bot_prepared(cx);
                            cx.notify();
                        },
                    )),
                );
            }

            let mut panel = col()
                .gap(px(6.0))
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(agent_row);

            if let Some(opts) = self.live_bots.agent_options_for(active_agent) {
                if !opts.models.is_empty() {
                    let mut m_row = row().flex_wrap().gap(px(5.0)).child(
                        chip_btn(
                            "live-bot-start-model-def",
                            t.tr("Default model", "默认模型"),
                            self.live_bots.chat_start_model.is_none(),
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.chat_start_model = None;
                            this.live_bots.chat_start_effort = None;
                            this.discard_live_bot_prepared(cx);
                            cx.notify();
                        })),
                    );
                    for (mi, choice) in opts.models.iter().take(12).enumerate() {
                        let sel = self.live_bots.chat_start_model.as_deref()
                            == Some(choice.value.as_str());
                        let val = choice.value.clone();
                        m_row = m_row.child(
                            chip_btn(("live-bot-start-model", mi), choice.name.clone(), sel, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_bots.chat_start_model = Some(val.clone());
                                    this.live_bots.chat_start_effort = None;
                                    this.discard_live_bot_prepared(cx);
                                    cx.notify();
                                })),
                        );
                    }
                    panel = panel.child(m_row);
                }

                let efforts = opts.efforts_for(active_model);
                if !efforts.is_empty() {
                    let mut e_row = row().flex_wrap().gap(px(5.0)).child(
                        chip_btn(
                            "live-bot-start-eff-def",
                            t.tr("Default effort", "默认强度"),
                            self.live_bots.chat_start_effort.is_none(),
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.chat_start_effort = None;
                            this.discard_live_bot_prepared(cx);
                            cx.notify();
                        })),
                    );
                    for (ei, choice) in efforts.iter().enumerate() {
                        let sel = self.live_bots.chat_start_effort.as_deref()
                            == Some(choice.value.as_str());
                        let val = choice.value.clone();
                        e_row = e_row.child(
                            chip_btn(("live-bot-start-eff", ei), choice.name.clone(), sel, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.live_bots.chat_start_effort = Some(val.clone());
                                    this.discard_live_bot_prepared(cx);
                                    cx.notify();
                                })),
                        );
                    }
                    panel = panel.child(e_row);
                }

                if !opts.modes.is_empty() {
                    let mut mode_row = row()
                        .flex_wrap()
                        .gap(px(5.0))
                        .child(icon("Shield01Icon", 12.0, t.c("text-tertiary")))
                        .child(
                            chip_btn(
                                "live-bot-start-mode-def",
                                t.tr("Default mode", "默认模式"),
                                self.live_bots.chat_start_mode.is_none(),
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.chat_start_mode = None;
                                this.discard_live_bot_prepared(cx);
                                cx.notify();
                            })),
                        );
                    for (mi, choice) in opts.modes.iter().enumerate() {
                        let allowed =
                            bot_mode_allowed_by_ceiling(active_agent, &choice.value, ceiling);
                        let sel = self.live_bots.chat_start_mode.as_deref()
                            == Some(choice.value.as_str());
                        let val = choice.value.clone();
                        mode_row = mode_row.child(
                            chip_btn(("live-bot-start-mode", mi), choice.name.clone(), sel, t)
                                .when(!allowed, |el| el.opacity(0.4))
                                .when(allowed, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_bots.chat_start_mode = Some(val.clone());
                                        this.discard_live_bot_prepared(cx);
                                        cx.notify();
                                    }))
                                }),
                        );
                    }
                    panel = panel.child(mode_row);
                }
            }

            wrap = wrap.child(panel);
        }

        wrap
    }

    pub(super) fn render_live_transcript_card(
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

        let can_open_thread = !sid.is_empty() && !archived_chat;
        let sid_open = sid.to_string();
        let active_turn = is_current
            && !work_view
            && !archived_chat
            && is_bot_session_active(self.live_bots.history_status.as_deref());
        let bid_stop = bot_id.to_string();
        let sid_stop = sid.to_string();
        let stopping = matches!(
            self.live_bots.mutation_kind(),
            Some(MutationKind::CancelChat { bot_id: id, .. }) if id == bot_id
        );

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
                    .when(active_turn, |el| {
                        el.child(
                            action_btn(
                                "live-bot-hist-stop-turn",
                                Some("Cancel01Icon"),
                                if stopping {
                                    t.tr("Stopping…", "停止中…")
                                } else {
                                    t.tr("Stop", "停止")
                                },
                                false,
                                t,
                            )
                            .text_color(t.c("danger"))
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.cancel_live_bot_chat(
                                        bid_stop.clone(),
                                        sid_stop.clone(),
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .when(can_open_thread, |el| {
                        el.child(
                            action_btn(
                                if work_view {
                                    "live-bot-work-hist-open-thread"
                                } else {
                                    "live-bot-chat-hist-open-thread"
                                },
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open session", "打开完整会话"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_bot_session_in_thread(&sid_open, window, cx);
                                },
                            )),
                        )
                    })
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
            entries_col =
                entries_col.child(self.render_live_transcript_entry(bot_id, sid, ei, entry, cx));
        }

        if let Some(preview) = &self.live_bots.diff_preview {
            card = card.child(self.render_live_bot_diff_preview_card(preview, cx));
        }
        card = card.child(entries_col);
        card
    }

    fn render_bot_chat_completions(
        &self,
        bot: &LiveBot,
        chat_text: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        match active_bot_chat_trigger(chat_text)? {
            ChatComposerTrigger::Slash(query) => {
                let q = query.to_ascii_lowercase();
                let mut chips = row().flex_wrap().gap(px(5.0));
                let matched: Vec<_> = self
                    .live_bots
                    .prepared_commands
                    .iter()
                    .filter(|cmd| q.is_empty() || cmd.name.to_ascii_lowercase().contains(&q))
                    .take(10)
                    .collect();
                if matched.is_empty() {
                    let bid = bot.id.clone();
                    return Some(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(7.0))
                            .bg(t.c("bg-app"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "No cached slash commands match. Click to fetch commands from this Bot's agent.",
                                        "未匹配到已缓存斜杠命令，可点击从智能体拉取命令列表。",
                                    )),
                            )
                            .child(
                                chip_btn(
                                    "live-bot-slash-fetch",
                                    t.tr("Load commands", "载入命令"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_live_bot_commands(bid.clone(), cx);
                                })),
                            ),
                    );
                }
                for (ci, cmd) in matched.into_iter().enumerate() {
                    let insert = format!("/{} ", cmd.name);
                    let label: SharedString = if cmd.description.is_empty() {
                        format!("/{}", cmd.name).into()
                    } else {
                        let desc: String = cmd.description.chars().take(36).collect();
                        format!("/{} · {desc}", cmd.name).into()
                    };
                    chips = chips.child(
                        chip_btn(("live-bot-slash-pick", ci), label, false, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                if let Some(inp) = this.live_bots.chat_input.clone() {
                                    inp.update(cx, |st, cx| {
                                        st.set_value(insert.clone(), window, cx)
                                    });
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                Some(
                    col()
                        .w_full()
                        .gap(px(5.0))
                        .p(px(8.0))
                        .rounded(px(7.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Slash commands", "斜杠命令")),
                        )
                        .child(chips),
                )
            }
            ChatComposerTrigger::Mention { start, query } => {
                let q = query.to_ascii_lowercase();
                let mut candidates: Vec<(String, String, &'static str)> = Vec::new();
                for other in &self.live_bots.bots {
                    if other.id == bot.id || other.collab.private {
                        continue;
                    }
                    if q.is_empty()
                        || other.handle.to_ascii_lowercase().contains(&q)
                        || other.name.to_ascii_lowercase().contains(&q)
                    {
                        candidates.push((
                            format!("@{}", other.handle),
                            format!("{} (@{})", other.name, other.handle),
                            t.tr("Bot", "Bot"),
                        ));
                    }
                }
                for grant in &bot.project_grants {
                    if q.is_empty() || grant.name.to_ascii_lowercase().contains(&q) {
                        candidates.push((
                            format!("@{}", grant.name),
                            grant.name.clone(),
                            t.tr("Project", "项目"),
                        ));
                    }
                }
                for grant in &bot.folder_grants {
                    if q.is_empty() || grant.name.to_ascii_lowercase().contains(&q) {
                        candidates.push((
                            format!("@{}", grant.name),
                            grant.name.clone(),
                            t.tr("Folder", "目录"),
                        ));
                    }
                }
                if candidates.is_empty() {
                    return None;
                }
                let prefix = chat_text[..start].to_string();
                let mut chips = row().flex_wrap().gap(px(5.0));
                for (mi, (token, label, kind_lbl)) in candidates.into_iter().take(10).enumerate() {
                    let next_text = format!("{prefix}{token} ");
                    let chip_label: SharedString = format!("{label} · {kind_lbl}").into();
                    chips = chips.child(
                        chip_btn(("live-bot-mention-pick", mi), chip_label, false, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                if let Some(inp) = this.live_bots.chat_input.clone() {
                                    inp.update(cx, |st, cx| {
                                        st.set_value(next_text.clone(), window, cx)
                                    });
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                Some(
                    col()
                        .w_full()
                        .gap(px(5.0))
                        .p(px(8.0))
                        .rounded(px(7.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Mention Bot or authorized resource",
                                    "提及 Bot 或已授权项目/目录",
                                )),
                        )
                        .child(chips),
                )
            }
        }
    }
}
