//! Bot Import (.zip / ROLE.md folder), Export (.zip), Cross-computer Move Home,
//! and Lifecycle Delete UI. Export, Move Home, and Delete delegate to canonical
//! `Workbench` actions in `bots_live.rs` to keep a single confirmation and state path.

use gpui::{Context, Div, FontWeight, MouseButton, div, prelude::*, px};
use gpui_component::input::Input;

use super::model::{ImportPreview, MigrationScanSnapshot, format_bytes};
use crate::{
    Workbench,
    pages::kit::{action_btn, pill_badge},
    settings::controls::{danger_btn, ghost_btn_small, secondary_btn, secondary_btn_small},
    ui::{col, icon, row},
};

impl Workbench {
    pub(super) fn render_space_transfer_section(
        &self,
        bot_id: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let remote = self.is_remote_workspace();
        let busy_work = self
            .live_bots
            .space
            .tasks
            .as_ref()
            .is_some_and(|s| s.busy_work);
        let online_remotes: Vec<_> = self
            .live_bots
            .space
            .effective_targets()
            .iter()
            .filter(|h| !h.self_host && h.online && h.host_id.is_some())
            .cloned()
            .collect();

        // 1. Export & Move Home card (delegates to canonical Workbench bot actions).
        let bot_export = bot_id.to_owned();
        let bot_targets = bot_id.to_owned();
        let mut move_row = row().flex_wrap().gap(px(6.0));
        if online_remotes.is_empty() {
            move_row = move_row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No other online paired computers available.",
                        "当前没有其他在线的已配对电脑。",
                    )),
            );
        } else {
            for (ti, host) in online_remotes.into_iter().enumerate() {
                let Some(host_id) = host.host_id.clone() else {
                    continue;
                };
                let host_name = host.name.clone();
                let bot_mv = bot_id.to_owned();
                let label = if t.zh {
                    format!("搬到 {}", host.name)
                } else {
                    format!("Move to {}", host.name)
                };
                move_row = move_row.child(
                    action_btn(
                        ("bot-space-move-home", ti),
                        Some("ArrowUpRight01Icon"),
                        label,
                        false,
                        t,
                    )
                    .when(busy_work, |el| el.opacity(0.45))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !busy_work {
                            this.begin_move_home_live_bot(
                                bot_mv.clone(),
                                host_id.clone(),
                                host_name.clone(),
                                cx,
                            );
                        }
                    })),
                );
            }
        }

        let export_move_card = col()
            .w_full()
            .p(px(12.0))
            .gap(px(10.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(
                row()
                    .w_full()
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Export Bot backup (.zip)", "导出 Bot 备份（.zip）")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Packages bot.json, ROLE.md, chats, memory, and workspace files without channel or webhook secrets.",
                                        "打包导出定义、ROLE.md、对话、记忆与工作区文件；渠道与 Webhook 密钥不会导出。",
                                    )),
                            ),
                    )
                    .child(secondary_btn(
                        t,
                        "bot-space-export-btn",
                        t.tr("Export…", "导出…"),
                        Some("Download04Icon"),
                        cx,
                        move |this, _, cx| {
                            this.export_live_bot(bot_export.clone(), cx);
                        },
                    )),
            )
            .child(div().h(px(1.0)).w_full().bg(t.c("border-subtle")))
            .child(
                col()
                    .w_full()
                    .gap(px(6.0))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Move to another computer", "迁移主电脑")),
                            )
                            .child(secondary_btn_small(
                                t,
                                "bot-space-refresh-targets",
                                t.tr("Refresh computers", "刷新电脑"),
                                Some("RefreshIcon"),
                                cx,
                                move |this, _, cx| {
                                    this.refresh_space_targets(&bot_targets, cx);
                                },
                            )),
                    )
                    .when(busy_work, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Finish or cancel active work before moving this Bot.",
                                    "在跑和等着的活做完后才能迁移主电脑。",
                                )),
                        )
                    })
                    .child(move_row),
            );

        // 2. Import Bot card (.zip export works everywhere; local folder/migration detection is local-only).
        let mut import_actions = row().flex_wrap().gap(px(8.0)).child(secondary_btn(
            t,
            "bot-space-import-zip",
            t.tr("Choose .zip export…", "选择 .zip 导出包…"),
            Some("Upload04Icon"),
            cx,
            |this, _, cx| {
                this.pick_import_zip(cx);
            },
        ));
        if !remote {
            import_actions = import_actions
                .child(secondary_btn(
                    t,
                    "bot-space-import-folder",
                    t.tr("Choose folder…", "选择文件夹…"),
                    Some("FolderOpenIcon"),
                    cx,
                    |this, _, cx| {
                        this.pick_import_folder(cx);
                    },
                ))
                .child(secondary_btn(
                    t,
                    "bot-space-detect-external",
                    t.tr("Detect external Bots", "检测外部工具 Bot"),
                    Some("Search01Icon"),
                    cx,
                    |this, _, cx| {
                        this.detect_migration_sources(cx);
                    },
                ));
        }

        let import_card = col()
            .w_full()
            .p(px(12.0))
            .gap(px(10.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(
                col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Import a Bot", "导入 Bot")),
                    )
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Import from a Kettu .zip export or a folder containing ROLE.md / SOUL.md. Imported Bots start with zero project grants and never import credentials.",
                                "支持导入 Kettu .zip 导出包或包含 ROLE.md / SOUL.md 的文件夹。导入后默认不授予任何项目权限，也绝不导入密钥凭据。",
                            )),
                    ),
            )
            .child(import_actions)
            .when(remote, |el| {
                el.child(
                    div()
                        .whitespace_normal()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Connected to a remote host: .zip import is available here; local folder and external tool migration run on the host computer.",
                            "当前处于远端主机连接：可直接导入 .zip 备份包；本地文件夹导入与外部工具扫描请在宿主机本地执行。",
                        )),
                )
            })
            .when(
                !remote && !self.live_bots.space.migration_sources.is_empty(),
                |el| {
                    let mut src_row = row().flex_wrap().gap(px(6.0));
                    for (si, src) in self
                        .live_bots
                        .space
                        .migration_sources
                        .iter()
                        .enumerate()
                    {
                        let source_id = src.source.clone();
                        let label = if src.detected {
                            if t.zh {
                                format!("扫描 {}", src.label)
                            } else {
                                format!("Scan {}", src.label)
                            }
                        } else if t.zh {
                            format!("{}（未检测到）", src.label)
                        } else {
                            format!("{} (not found)", src.label)
                        };
                        let detected = src.detected;
                        src_row = src_row.child(
                            action_btn(("bot-space-mig-src", si), None, label, detected, t)
                                .when(!detected, |b| b.opacity(0.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if detected {
                                        this.scan_migration_source(source_id.clone(), cx);
                                    }
                                })),
                        );
                    }
                    el.child(src_row)
                },
            )
            .when_some(
                (!remote)
                    .then_some(self.live_bots.space.migration_scan.as_ref())
                    .flatten(),
                |el, scan| el.child(self.render_migration_scan_card(scan, cx)),
            )
            .when_some(self.live_bots.space.import_preview.as_ref(), |el, preview| {
                el.child(self.render_import_preview_card(preview, cx))
            });

        // 3. Delete Bot card (delegates to canonical `begin_delete_live_bot` dialog).
        let bot_del = bot_id.to_owned();
        let delete_card = col()
            .w_full()
            .p(px(12.0))
            .gap(px(8.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .w_full()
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("danger"))
                                    .child(t.tr("Delete this Bot", "删除此 Bot")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Permanently removes chats, memory, ROLE.md, and workspace files. You can choose whether to keep project work sessions in the delete dialog.",
                                        "永久删除对话、记忆、ROLE.md 与工作区文件；删除弹窗中可选择是否保留各项目的工作会话。",
                                    )),
                            ),
                    )
                    .child(danger_btn(
                        t,
                        "bot-space-delete-bot",
                        t.tr("Delete Bot…", "删除 Bot…"),
                        false,
                        cx,
                        move |this, _, cx| {
                            this.begin_delete_live_bot(bot_del.clone(), cx);
                        },
                    )),
            );

        col()
            .w_full()
            .gap(px(10.0))
            .child(export_move_card)
            .child(import_card)
            .child(delete_card)
    }

    fn render_import_preview_card(&self, preview: &ImportPreview, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let has_security_notes = !preview.skipped_secrets.is_empty()
            || preview.traversal_rejected_count > 0
            || preview.skipped_symlinks > 0;

        let mut summary_pills = row()
            .flex_wrap()
            .gap(px(5.0))
            .child(pill_badge(
                preview.role_source.clone(),
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ))
            .child(pill_badge(
                format_bytes(preview.role_bytes),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ))
            .child(pill_badge(
                if t.zh {
                    format!("{} 条记忆", preview.memory_count)
                } else {
                    format!("{} memories", preview.memory_count)
                },
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ))
            .child(pill_badge(
                if t.zh {
                    format!("{} 个工作区文件", preview.space_file_count)
                } else {
                    format!("{} workspace files", preview.space_file_count)
                },
                t.c("bg-subtle"),
                t.c("text-secondary"),
            ))
            .child(pill_badge(
                t.tr("Zero project grants", "0 项项目授权"),
                t.c("success-tint"),
                t.c("success"),
            ));

        if !preview.skipped_secrets.is_empty() {
            summary_pills = summary_pills.child(pill_badge(
                if t.zh {
                    format!("已跳过 {} 个密钥文件", preview.skipped_secrets.len())
                } else {
                    format!("{} secret file(s) skipped", preview.skipped_secrets.len())
                },
                t.c("warning-tint"),
                t.c("warning"),
            ));
        }

        let mut card = col()
            .w_full()
            .p(px(11.0))
            .gap(px(8.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-strong"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(format!("{} ({})", preview.source_label, preview.kind)),
                    )
                    .child(ghost_btn_small(
                        t,
                        "bot-space-import-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, _, cx| {
                            this.live_bots.space.import_preview = None;
                            cx.notify();
                        },
                    )),
            )
            .child(summary_pills);

        if has_security_notes {
            let note = if t.zh {
                format!(
                    "安全检查：已自动拦截 {} 个越界路径、{} 个符号链接，并跳过 {} 个疑似凭据文件。",
                    preview.traversal_rejected_count,
                    preview.skipped_symlinks,
                    preview.skipped_secrets.len()
                )
            } else {
                format!(
                    "Security check: blocked {} traversal path(s), {} symlink(s), and skipped {} credential-like file(s).",
                    preview.traversal_rejected_count,
                    preview.skipped_symlinks,
                    preview.skipped_secrets.len()
                )
            };
            card = card.child(
                row()
                    .gap(px(6.0))
                    .child(icon("Alert02Icon", 13.5, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("warning"))
                            .child(note),
                    ),
            );
        }

        if !preview.description.is_empty() {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(preview.description.clone()),
            );
        }

        if !preview.role_preview.is_empty() {
            card = card.child(
                div()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(t.c("bg-app"))
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("text-secondary"))
                    .child(preview.role_preview.clone()),
            );
        }

        if !preview.memory_titles.is_empty() {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(format!(
                        "{}: {}",
                        t.tr("Memories", "将导入记忆"),
                        preview.memory_titles.join(", ")
                    )),
            );
        }

        if !preview.space_file_names.is_empty() {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(format!(
                        "{}: {}",
                        t.tr("Workspace files", "将导入文件"),
                        preview.space_file_names.join(", ")
                    )),
            );
        }

        let mut fields = row().w_full().flex_wrap().gap(px(8.0));
        if let Some(name_inp) = self.live_bots.space.import_name_input.as_ref() {
            fields = fields.child(
                row()
                    .flex_1()
                    .min_w(px(160.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Input::new(name_inp)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.0))
                            .px_0()
                            .py_0(),
                    ),
            );
        }
        if let Some(handle_inp) = self.live_bots.space.import_handle_input.as_ref() {
            fields = fields.child(
                row()
                    .flex_1()
                    .min_w(px(140.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Input::new(handle_inp)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .text_size(px(12.0))
                            .px_0()
                            .py_0(),
                    ),
            );
        }

        card.child(fields).child(
            row().justify_end().child(
                action_btn(
                    "bot-space-import-confirm",
                    Some("Tick02Icon"),
                    t.tr("Confirm import", "确认导入"),
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.apply_staged_import(cx);
                })),
            ),
        )
    }

    fn render_migration_scan_card(
        &self,
        scan: &MigrationScanSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut card = col()
            .w_full()
            .p(px(11.0))
            .gap(px(8.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-strong"))
            .bg(t.c("bg-surface"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(if t.zh {
                                format!("来自 {} 的可迁移 Bot", scan.source_label)
                            } else {
                                format!("Detected Bots from {}", scan.source_label)
                            }),
                    )
                    .child(ghost_btn_small(
                        t,
                        "bot-space-mig-close",
                        t.tr("Close", "关闭"),
                        cx,
                        |this, _, cx| {
                            this.live_bots.space.migration_scan = None;
                            cx.notify();
                        },
                    )),
            );

        for (bi, bot) in scan.bots.iter().enumerate() {
            let plan_id = scan.plan_id.clone();
            let bot_id = bot.bot_id.clone();
            let name = bot.proposed_name.clone();
            let handle = bot.proposed_handle.clone();
            let meta = if t.zh {
                format!(
                    "@{} · {} ({}) · {} 条记忆 · {} 个暂停定时任务 · {} 个文件",
                    bot.proposed_handle,
                    bot.role_source,
                    format_bytes(bot.role_bytes),
                    bot.memory_count,
                    bot.routine_count,
                    bot.workspace_file_count
                )
            } else {
                format!(
                    "@{} · {} ({}) · {} memories · {} paused routines · {} files",
                    bot.proposed_handle,
                    bot.role_source,
                    format_bytes(bot.role_bytes),
                    bot.memory_count,
                    bot.routine_count,
                    bot.workspace_file_count
                )
            };
            card = card.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .p(px(9.0))
                    .rounded(px(7.0))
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
                                    .child(bot.proposed_name.clone()),
                            )
                            .when(!bot.description.is_empty(), |el| {
                                el.child(
                                    div()
                                        .whitespace_normal()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .child(bot.description.clone()),
                                )
                            })
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(meta),
                            )
                            .when(bot.skipped_secret_count > 0, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("warning"))
                                        .child(if t.zh {
                                            format!(
                                                "已自动跳过 {} 个凭据/密钥项，且不授予项目权限",
                                                bot.skipped_secret_count
                                            )
                                        } else {
                                            format!(
                                                "Skipped {} credential item(s); zero project grants",
                                                bot.skipped_secret_count
                                            )
                                        }),
                                )
                            }),
                    )
                    .child(
                        action_btn(
                            ("bot-space-mig-import", bi),
                            Some("Tick02Icon"),
                            t.tr("Import", "导入"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.apply_migration_bot(
                                plan_id.clone(),
                                bot_id.clone(),
                                name.clone(),
                                handle.clone(),
                                cx,
                            );
                        })),
                    ),
            );
        }
        card
    }
}
