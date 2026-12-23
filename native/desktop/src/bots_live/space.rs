//! Bot Space, Workspace Files, Bot Memory (proposals + saved documents),
//! Delivery/Task lifecycle, Handoff, and Import/Export/Migration views for GPUI `--live` mode.

mod actions;
mod files_view;
mod memory_view;
mod model;
mod tasks_view;
mod transfer_view;
pub(crate) mod work;

#[allow(unused_imports)]
pub(crate) use model::{BotSpaceNeedsYouSummary, SpaceSection, State, space_error_label};

use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px};

use crate::{
    Workbench,
    pages::kit::{action_btn, empty_card, pill_badge, seg_btn, seg_track, surface_card},
    ui::{icon, row},
};

impl Workbench {
    pub(crate) fn render_bot_space(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        if self.live.is_none() || !self.services_ready() {
            return empty_card(
                "Folder01Icon",
                t.tr("Bot Space unavailable", "Bot 空间暂不可用"),
                t.tr(
                    "Connect to the Kettu host to browse Bot files, manage Bot memories, handle task deliveries, or import and export Bots.",
                    "连接 Kettu 主机后，即可浏览 Bot 工作区文件、读写 Bot 记忆、处理交付与归档任务，或执行导入导出与迁移。",
                ),
                t,
            )
            .into_any_element();
        }

        self.ensure_bot_space_loaded(bot_id, window, cx);

        let section = self.live_bots.space.section;
        let files_count = self.live_bots.space.total_space_files();
        let needs_count = self.live_bots.space.needs_attention_tasks_count();
        let memory_count = self.live_bots.space.memory_badge_count();
        let loading = self.live_bots.space.is_busy();
        let bot_id_refresh = bot_id.to_owned();

        let tab_bar = row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(
                seg_track(t)
                    .child(
                        seg_btn(
                            "bot-space-tab-files",
                            t.tr("Files", "文件"),
                            (files_count > 0).then_some(files_count),
                            section == SpaceSection::Files,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.section = SpaceSection::Files;
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "bot-space-tab-tasks",
                            t.tr("Delivery & Tasks", "交付与任务"),
                            (needs_count > 0).then_some(needs_count),
                            section == SpaceSection::Tasks,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.section = SpaceSection::Tasks;
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "bot-space-tab-memory",
                            t.tr("Memory", "记忆"),
                            (memory_count > 0).then_some(memory_count),
                            section == SpaceSection::Memory,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.section = SpaceSection::Memory;
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "bot-space-tab-transfer",
                            t.tr("Transfer", "导入导出与迁移"),
                            None,
                            section == SpaceSection::Transfer,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.space.section = SpaceSection::Transfer;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .gap(px(6.0))
                    .when(loading, |el| {
                        el.child(pill_badge(
                            t.tr("Working…", "处理中…"),
                            t.c("bg-subtle"),
                            t.c("text-tertiary"),
                        ))
                    })
                    .child(
                        action_btn(
                            "bot-space-refresh-all",
                            Some("RefreshIcon"),
                            t.tr("Refresh", "刷新"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_bot_space(&bot_id_refresh, cx);
                        })),
                    ),
            );

        let error_banner = self.live_bots.space.error.as_deref().map(|code| {
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(t.c("danger-border"))
                .bg(t.c("danger-tint"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.0))
                        .child(icon("Alert02Icon", 14.0, t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary"))
                                .child(space_error_label(code, t)),
                        ),
                )
                .child(
                    action_btn(
                        "bot-space-dismiss-err",
                        Some("Cancel01Icon"),
                        t.tr("Dismiss", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.space.error = None;
                        cx.notify();
                    })),
                )
        });

        let undo_banner = self.live_bots.space.last_archived.clone().map(|ids| {
            let count = ids.len();
            let bot_undo = bot_id.to_owned();
            let msg: SharedString = if t.zh {
                format!("已忽略 {count} 件任务 · 工作记录仍保留").into()
            } else if count == 1 {
                "Dismissed 1 task · Kept in work record".into()
            } else {
                format!("Dismissed {count} tasks · Kept in work record").into()
            };
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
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
                                "bot-space-undo-archive",
                                Some("ArrowReloadHorizontalIcon"),
                                t.tr("Undo", "撤销"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_space_unarchive(&bot_undo, ids.clone(), cx);
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                "bot-space-dismiss-undo",
                                Some("Cancel01Icon"),
                                t.tr("Dismiss", "关闭"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_bots.space.last_archived = None;
                                cx.notify();
                            })),
                        ),
                )
        });

        let body = match section {
            SpaceSection::Files => self.render_space_files_section(bot_id, cx),
            SpaceSection::Tasks => self.render_space_tasks_section(bot_id, cx),
            SpaceSection::Memory => self.render_space_memory_section(bot_id, cx),
            SpaceSection::Transfer => self.render_space_transfer_section(bot_id, cx),
        };

        surface_card(t)
            .w_full()
            .p(px(14.0))
            .gap(px(12.0))
            .child(
                row().justify_between().gap(px(8.0)).child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Bot Space & Operations", "Bot 工作区与操作")),
                ),
            )
            .child(tab_bar)
            .when_some(error_banner, |el, banner| el.child(banner))
            .when_some(undo_banner, |el, banner| el.child(banner))
            .child(body)
            .into_any_element()
    }
}
