//! Bot Overview Memory & Workspace quick-access card: shows saved Bot memory count,
//! pending external memory proposals, delivery-choice count, and direct jumps into
//! Memory list / New memory / Workspace files / Deliveries & Import-Migration.

use gpui::{Div, FontWeight, SharedString, div, prelude::*, px};

use crate::{
    Workbench,
    bots_live::{LiveBot, space::SpaceSection},
    pages::kit::{action_btn, pill_badge, surface_card},
    ui::{icon, row},
};

impl Workbench {
    pub(super) fn render_overview_memory_and_space_card(
        &self,
        bot: &LiveBot,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let read_only = self.is_live_bot_home_offline() || bot.relocated_to.is_some();
        let needs = self.bot_space_needs_you_summary(&bot.id);

        let bid_mem = bot.id.clone();
        let bid_new_mem = bot.id.clone();
        let bid_prop = bot.id.clone();
        let bid_files = bot.id.clone();
        let bid_tasks = bot.id.clone();
        let bid_transfer = bot.id.clone();

        let mem_badge: SharedString = if t.zh {
            format!("{} 条已保存记忆", bot.memory_count).into()
        } else {
            format!("{} saved", bot.memory_count).into()
        };

        let mut badges = row().flex_wrap().gap(px(6.0)).child(pill_badge(
            mem_badge,
            t.c("bg-subtle"),
            t.c("text-secondary"),
        ));

        if needs.memory_proposals > 0 {
            badges = badges.child(pill_badge(
                if t.zh {
                    format!("{} 条待审批提议", needs.memory_proposals)
                } else {
                    format!("{} proposal(s) waiting", needs.memory_proposals)
                },
                t.c("warning-tint"),
                t.c("warning"),
            ));
        }

        if needs.delivery_choices > 0 {
            badges = badges.child(pill_badge(
                if t.zh {
                    format!("{} 项待定交付", needs.delivery_choices)
                } else {
                    format!("{} delivery choice(s)", needs.delivery_choices)
                },
                t.c("warning-tint"),
                t.c("warning"),
            ));
        }

        let mut card = surface_card(t)
            .p(px(16.0))
            .gap(px(10.0))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("Notebook01Icon", 14.5, t.c("icon-default")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Memory & Space", "记忆与工作空间")),
                            ),
                    )
                    .child(badges),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Browse, search, and edit this Bot's saved memories, approve external memory proposals, or open its workspace files and task deliveries.",
                        "可浏览、检索与编辑此 Bot 的已保存记忆、审批外部记忆提议，或直接前往工作区文件与交付任务。",
                    )),
            );

        if needs.memory_proposals > 0 {
            let prop_msg: SharedString = if t.zh {
                format!(
                    "有 {} 条来自外部会话的记忆提议等待你确认后写入。",
                    needs.memory_proposals
                )
                .into()
            } else {
                format!(
                    "{} proposed memory entry(s) from external sessions await your approval.",
                    needs.memory_proposals
                )
                .into()
            };
            card = card.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("warning"))
                    .bg(t.c("warning-tint"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.0))
                            .child(icon("Message01Icon", 14.0, t.c("warning")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .child(prop_msg),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-bot-ov-mem-review-props",
                            Some("Tick02Icon"),
                            t.tr("Review proposals", "审批提议"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_bot_memory_section(&bid_prop, window, cx);
                            },
                        )),
                    ),
            );
        }

        let quick_actions = row()
            .flex_wrap()
            .gap(px(6.0))
            .child(
                action_btn(
                    "live-bot-ov-open-memories",
                    Some("Notebook01Icon"),
                    t.tr("Memories", "记忆列表"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_bot_memory_section(&bid_mem, window, cx);
                })),
            )
            .when(!read_only, |el| {
                el.child(
                    action_btn(
                        "live-bot-ov-new-memory",
                        Some("Add01Icon"),
                        t.tr("New memory", "新建记忆"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_bot_memory_create(&bid_new_mem, window, cx);
                    })),
                )
            })
            .child(
                action_btn(
                    "live-bot-ov-open-space-files",
                    Some("Folder01Icon"),
                    t.tr("Workspace files", "工作区文件"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_bot_space_section(&bid_files, SpaceSection::Files, window, cx);
                })),
            )
            .child(
                action_btn(
                    "live-bot-ov-open-space-tasks",
                    Some("Clock01Icon"),
                    t.tr("Deliveries & handoffs", "交付与交接"),
                    needs.delivery_choices > 0,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_bot_space_section(&bid_tasks, SpaceSection::Tasks, window, cx);
                })),
            )
            .child(
                action_btn(
                    "live-bot-ov-open-space-transfer",
                    Some("Upload04Icon"),
                    t.tr("Import & migrate", "导入与迁移"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_bot_space_section(&bid_transfer, SpaceSection::Transfer, window, cx);
                })),
            );

        card.child(quick_actions)
    }
}
