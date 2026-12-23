//! Unified Import Bot modal (`import-bot-dialog.tsx`, #6809):
//! - Two-column modal supporting detected Orca Bots, Kettu `.zip` exports, and `ROLE.md` / `SOUL.md` folders
//! - Collision-safe proposed identity (`<Name> 2`) — never overwrites existing Bots
//! - Explicit per-project access selector strictly defaulting to `No access` (zero silent grants)
//! - Security shield summarizing automatically skipped credentials, secret-flagged memories,
//!   and rejected archive traversal entries

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, SharedString, Window, div, px};

use crate::Workbench;
use crate::settings::controls::{
    PillTone, card, disabled_secondary_btn_small, primary_btn_small, secondary_btn,
    secondary_btn_small, status_pill,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, dialog_shadow, icon, row, scrollbar, sheet};

use super::view::{modal_backdrop, notice_banner};
use super::{
    BotAccessChoice, BotImportSourceSlot, BotOfflineKind, format_bytes, migration_error_label,
};

fn origin_badge(origin: &str, t: Theme) -> &'static str {
    match origin {
        "orca" => "Orca",
        "t3" => "T3 Code",
        "paseo" => "Paseo",
        "kettu-zip" => t.tr("Kettu .zip", "Kettu 导出包"),
        _ => t.tr("Folder", "本地目录"),
    }
}

impl Workbench {
    pub(super) fn render_migration_bot_modal(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        if !self.live_migration.bot_modal.open {
            return None;
        }
        let t = self.theme;
        let vw = window.viewport_size().width.as_f32();
        let vh = window.viewport_size().height.as_f32();
        let narrow = vw < 720.;
        let importing = self.live_migration.bot_modal.importing;
        let scanning = self.live_migration.bot_modal.scanning;
        let picking = self.live_migration.picking;

        let active_slot = self.active_bot_import_slot().cloned();
        let selected_key = self.live_migration.bot_modal.selected_key.clone();
        let detected_slots = self.live_migration.bot_modal.detected_slots.clone();
        let zip_slot = self.live_migration.bot_modal.zip_slot.clone();
        let folder_slot = self.live_migration.bot_modal.folder_slot.clone();
        let projects = self.live_migration.bot_modal.projects.clone();
        let access_map = self.live_migration.bot_modal.access_by_path.clone();

        let header = row()
            .w_full()
            .px(px(20.))
            .pt(px(16.))
            .pb(px(12.))
            .items_start()
            .justify_between()
            .gap(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Import Bot", "导入独立 Bot")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Import a standalone Bot from Orca, a Kettu .zip export, or a ROLE.md / SOUL.md folder. Routines stay paused and project access defaults to none.",
                                "从 Orca、Kettu .zip 导出包或含 ROLE.md / SOUL.md 的目录导入独立 Bot。定时默认暂停，项目默认无权限。",
                            )),
                    ),
            )
            .when(!importing, |el| {
                el.child(
                    row()
                        .id("migration-bot-close")
                        .w(px(28.))
                        .h(px(28.))
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(scan_id) =
                                this.live_migration.bot_modal.active_scan_id.take()
                            {
                                this.request_migration_cancel_scan(scan_id, cx);
                            }
                            this.live_migration.bot_modal.open = false;
                            cx.notify();
                        }))
                        .child(icon("Cancel01Icon", 15., t.c("shell-muted"))),
                )
            });

        // Left rail: detected Bots + offline .zip & folder pickers
        let mut rail = col().w_full().p(px(12.)).gap(px(12.)).child(
            col()
                .gap(px(6.))
                .child(
                    row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Detected Bots", "自动发现的 Bot")),
                        )
                        .child(secondary_btn_small(
                            t,
                            "migration-bot-rescan-orca",
                            if scanning {
                                t.tr("Scanning…", "扫描中…")
                            } else {
                                t.tr("Scan Orca", "扫描 Orca")
                            },
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| {
                                if !this.live_migration.bot_modal.scanning {
                                    let scan_id = this.live_migration.next_scan_id("orca-bots");
                                    this.live_migration.bot_modal.scanning = true;
                                    this.live_migration.bot_modal.scan_error = None;
                                    this.live_migration.bot_modal.active_scan_id =
                                        Some(scan_id.clone());
                                    this.request_migration_scan(
                                        scan_id,
                                        "orca".to_owned(),
                                        None,
                                        true,
                                        cx,
                                    );
                                    cx.notify();
                                }
                            },
                        )),
                )
                .when(detected_slots.is_empty() && !scanning, |el| {
                    el.child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("No external Bots loaded yet.", "暂未加载到外部 Bot。")),
                    )
                }),
        );

        for slot in &detected_slots {
            let key = format!("detected:{}", slot.bot.id);
            let active = selected_key.as_deref() == Some(key.as_str())
                || (selected_key.is_none()
                    && active_slot
                        .as_ref()
                        .is_some_and(|a| a.bot.id == slot.bot.id));
            rail = rail.child(self.render_bot_rail_item(key, slot, active, cx));
        }

        // Offline package pickers
        let zip_btn = if picking || importing {
            disabled_secondary_btn_small(
                t,
                "migration-bot-pick-zip",
                t.tr("Choose .zip archive…", "选择 .zip 导出包…"),
            )
        } else {
            secondary_btn_small(
                t,
                "migration-bot-pick-zip",
                t.tr("Choose .zip archive…", "选择 .zip 导出包…"),
                Some("Archive01Icon"),
                cx,
                |this, _, cx| {
                    this.pick_migration_path(
                        true,
                        false,
                        |this, picked, cx| {
                            let scan_id = this.live_migration.next_scan_id("botzip");
                            this.live_migration.bot_modal.scanning = true;
                            this.live_migration.bot_modal.scan_error = None;
                            this.request_migration_inspect_offline(
                                scan_id,
                                picked,
                                Some(BotOfflineKind::Zip),
                                cx,
                            );
                        },
                        cx,
                    );
                },
            )
        };

        let folder_btn = if picking || importing {
            disabled_secondary_btn_small(
                t,
                "migration-bot-pick-folder",
                t.tr("Choose Bot folder…", "选择 Bot 目录…"),
            )
        } else {
            secondary_btn_small(
                t,
                "migration-bot-pick-folder",
                t.tr("Choose Bot folder…", "选择 Bot 目录…"),
                Some("Folder01Icon"),
                cx,
                |this, _, cx| {
                    this.pick_migration_path(
                        false,
                        true,
                        |this, picked, cx| {
                            let scan_id = this.live_migration.next_scan_id("botdir");
                            this.live_migration.bot_modal.scanning = true;
                            this.live_migration.bot_modal.scan_error = None;
                            this.request_migration_inspect_offline(
                                scan_id,
                                picked,
                                Some(BotOfflineKind::Folder),
                                cx,
                            );
                        },
                        cx,
                    );
                },
            )
        };

        let mut offline_sec = col()
            .pt(px(8.))
            .gap(px(6.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Offline packages", "离线包与目录")),
            )
            .child(zip_btn)
            .child(folder_btn);

        if let Some(ref z) = zip_slot {
            let active = selected_key.as_deref() == Some("offline:zip");
            offline_sec = offline_sec.child(self.render_bot_rail_item(
                "offline:zip".to_owned(),
                z,
                active,
                cx,
            ));
        }
        if let Some(ref f) = folder_slot {
            let active = selected_key.as_deref() == Some("offline:folder");
            offline_sec = offline_sec.child(self.render_bot_rail_item(
                "offline:folder".to_owned(),
                f,
                active,
                cx,
            ));
        }
        rail = rail.child(offline_sec);

        // Right detail pane
        let detail_pane = self.render_bot_detail_pane(
            active_slot.as_ref(),
            &projects,
            &access_map,
            importing,
            cx,
        );
        let rail_scroll = self.live_migration.bot_modal.rail_scroll.clone();
        let detail_scroll = self.live_migration.bot_modal.detail_scroll.clone();
        let rail_scrollable = div()
            .relative()
            .size_full()
            .min_h_0()
            .child(
                div()
                    .id("migration-bot-rail-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&rail_scroll)
                    .pr(px(SCROLLBAR_WIDTH))
                    .child(rail),
            )
            .child(scrollbar("migration-bot-rail-scrollbar", &rail_scroll, t));
        let detail_scrollable = div()
            .relative()
            .size_full()
            .min_h_0()
            .child(
                div()
                    .id("migration-bot-detail-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&detail_scroll)
                    .pr(px(SCROLLBAR_WIDTH))
                    .child(detail_pane),
            )
            .child(scrollbar(
                "migration-bot-detail-scrollbar",
                &detail_scroll,
                t,
            ));

        let split = if narrow {
            col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .h(px(190.))
                        .flex_shrink_0()
                        .border_b_1()
                        .border_color(t.c("border-subtle"))
                        .child(rail_scrollable),
                )
                .child(div().flex_1().min_h_0().child(detail_scrollable))
                .into_any_element()
        } else {
            row()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .w(px(240.))
                        .h_full()
                        .flex_shrink_0()
                        .border_r_1()
                        .border_color(t.c("border-subtle"))
                        .child(rail_scrollable),
                )
                .child(div().flex_1().min_w_0().h_full().child(detail_scrollable))
                .into_any_element()
        };

        let footer = row()
            .w_full()
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr(
                        "Never overwrites existing Bots · zero silent project grants",
                        "绝不覆盖现有 Bot · 不自动继承任何项目权限",
                    )),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(secondary_btn(
                        t,
                        "migration-bot-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, _, cx| {
                            if !this.live_migration.bot_modal.importing {
                                if let Some(scan_id) =
                                    this.live_migration.bot_modal.active_scan_id.take()
                                {
                                    this.request_migration_cancel_scan(scan_id, cx);
                                }
                                this.live_migration.bot_modal.open = false;
                                cx.notify();
                            }
                        },
                    ))
                    .child(primary_btn_small(
                        t,
                        "migration-bot-confirm",
                        if importing {
                            t.tr("Importing…", "导入中…")
                        } else {
                            t.tr("Import Bot", "导入 Bot")
                        },
                        !importing && active_slot.is_some(),
                        cx,
                        |this, _, cx| {
                            this.request_migration_bot_apply(cx);
                            cx.notify();
                        },
                    )),
            );

        let modal = sheet(t)
            .w(px(vw.min(790.) - 32.))
            .h(px((vh - 56.).clamp(420., 640.)))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .overflow_hidden()
            .child(
                col()
                    .w_full()
                    .h_full()
                    .min_h_0()
                    .child(header)
                    .child(split)
                    .child(footer),
            );

        Some(modal_backdrop("migration-bot-backdrop", modal, t))
    }

    fn render_bot_rail_item(
        &self,
        key: String,
        slot: &BotImportSourceSlot,
        active: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let select_key = key.clone();
        row()
            .id(SharedString::from(format!("migration-bot-rail-{key}")))
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .bg(if active {
                t.c("shell-accent-soft")
            } else {
                gpui::transparent_black()
            })
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_migration.bot_modal.selected_key = Some(select_key.clone());
                this.live_migration.bot_modal.access_by_path.clear();
                this.live_migration.bot_modal.import_error = None;
                cx.notify();
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(slot.bot.proposed_name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-muted"))
                            .child(format!(
                                "{} · {}",
                                origin_badge(&slot.bot.origin, t),
                                slot.label
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_bot_detail_pane(
        &self,
        slot: Option<&BotImportSourceSlot>,
        projects: &[super::WireGrantableProject],
        access_map: &std::collections::BTreeMap<String, BotAccessChoice>,
        importing: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut pane = col().w_full().p(px(16.)).gap(px(12.));

        if let Some(err) = self.live_migration.bot_modal.scan_error.as_deref() {
            pane = pane.child(notice_banner(
                true,
                t.tr("Package inspection failed", "检查离线包失败"),
                migration_error_label(err, t),
                t,
            ));
        }

        let Some(slot) = slot else {
            return pane.child(
                div()
                    .py(px(32.))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr(
                        "Choose a detected Orca Bot, a Kettu .zip export, or a folder containing ROLE.md / SOUL.md on the left.",
                        "请在左侧选择自动发现的 Orca Bot、Kettu .zip 导出包或含 ROLE.md / SOUL.md 的目录。",
                    )),
            );
        };

        let bot = &slot.bot;
        pane = pane.child(
            col()
                .gap(px(4.))
                .child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(15.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(bot.proposed_name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-faint"))
                                .child(format!("@{}", bot.proposed_handle)),
                        )
                        .child(status_pill(
                            t,
                            PillTone::Accent,
                            origin_badge(&bot.origin, t),
                        )),
                )
                .when(bot.collided, |el| {
                    let note = if t.zh {
                        format!(
                            "已存在同名 Bot「{}」，将作为新 Bot「{}」导入而不覆盖。",
                            bot.existing_name.as_deref().unwrap_or(""),
                            bot.proposed_name
                        )
                    } else {
                        format!(
                            "Renamed to avoid overwriting existing Bot \"{}\".",
                            bot.existing_name.as_deref().unwrap_or("")
                        )
                    };
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("settings-warn-ink"))
                            .child(note),
                    )
                })
                .when_some(bot.description.as_ref(), |el, desc| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(desc.clone()),
                    )
                }),
        );

        // Contents summary card
        let mut facts = vec![format!("{} ({} chars)", bot.role_source, bot.role_chars)];
        if bot.memories_count > 0 {
            facts.push(if t.zh {
                format!("{} 条干净记忆", bot.memories_count)
            } else {
                format!("{} clean memories", bot.memories_count)
            });
        }
        if bot.skill_refs_count > 0 {
            facts.push(if t.zh {
                format!("{} 个 Skill 提示", bot.skill_refs_count)
            } else {
                format!("{} skill hints", bot.skill_refs_count)
            });
        }
        if bot.workspace_file_count > 0 {
            facts.push(if t.zh {
                format!("{} 个安全工作区文件", bot.workspace_file_count)
            } else {
                format!("{} safe workspace files", bot.workspace_file_count)
            });
        }
        if bot.routines_count > 0 {
            facts.push(if t.zh {
                format!("{} 条定时（导入后暂停）", bot.routines_count)
            } else {
                format!("{} routines (paused)", bot.routines_count)
            });
        }
        if let Some(sz) = bot.archive_size_bytes {
            facts.push(format_bytes(sz));
        }

        pane = pane.child(
            card(t, true).mt(px(0.)).child(
                col()
                    .p(px(12.))
                    .gap(px(6.))
                    .child(
                        row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Included content", "包含内容")),
                            )
                            .when(bot.zip_checked, |el| {
                                el.child(status_pill(
                                    t,
                                    PillTone::Success,
                                    t.tr("Archive checked", "归档安全已检查"),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(facts.join(" · ")),
                    ),
            ),
        );

        // Security shield for credentials / secret memories / zip traversal rejections
        if bot.skipped_credential_count > 0
            || !bot.secret_memory_labels.is_empty()
            || bot.zip_traversal_rejected_count > 0
        {
            let mut shield_parts = Vec::new();
            if bot.skipped_credential_count > 0 {
                shield_parts.push(if t.zh {
                    format!("已跳过 {} 项凭据文件", bot.skipped_credential_count)
                } else {
                    format!("{} credential files skipped", bot.skipped_credential_count)
                });
            }
            if !bot.secret_memory_labels.is_empty() {
                shield_parts.push(if t.zh {
                    format!(
                        "已过滤疑似含密钥记忆：{}",
                        bot.secret_memory_labels.join(", ")
                    )
                } else {
                    format!(
                        "Secret-flagged memories excluded: {}",
                        bot.secret_memory_labels.join(", ")
                    )
                });
            }
            if bot.zip_traversal_rejected_count > 0 {
                shield_parts.push(if t.zh {
                    format!(
                        "已拦截 {} 个越界路径或符号链接条目",
                        bot.zip_traversal_rejected_count
                    )
                } else {
                    format!(
                        "{} path-traversal / symlink entries rejected",
                        bot.zip_traversal_rejected_count
                    )
                });
            }
            pane = pane.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("shell-hover"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Shield01Icon", 15., t.c("success")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-text"))
                            .child(shield_parts.join(" · ")),
                    ),
            );
        }

        // Explicit Project Access (strictly defaults to No access — zero silent grants!)
        let mut grants_col = col().gap(px(6.)).child(
            div()
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-muted"))
                .child(t.tr(
                    "Project access (defaults to No access)",
                    "项目授权（默认无权限，按需显式开启）",
                )),
        );

        if projects.is_empty() {
            grants_col = grants_col.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr(
                        "No projects in sidebar. You can grant project access later in Bot settings.",
                        "侧边栏暂无项目，导入后可随时在 Bot 设置中授权。",
                    )),
            );
        } else {
            let mut grants_card = card(t, true).mt(px(0.));
            for (idx, proj) in projects.iter().enumerate() {
                let current = access_map
                    .get(&proj.path)
                    .copied()
                    .unwrap_or(BotAccessChoice::None);
                let p_none = proj.path.clone();
                let p_read = proj.path.clone();
                let p_write = proj.path.clone();

                let choice_pill = |id_suffix: &str,
                                   label: &'static str,
                                   choice: BotAccessChoice,
                                   path: String,
                                   cx: &mut gpui::Context<Self>| {
                    let selected = current == choice;
                    row()
                        .id(SharedString::from(format!(
                            "migration-bot-grant-{idx}-{id_suffix}"
                        )))
                        .px(px(8.))
                        .h(px(22.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(if selected {
                            t.c("shell-accent-soft")
                        } else {
                            t.c("shell-hover")
                        })
                        .text_size(px(t.ui - 1.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if selected {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .when(!importing, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                if choice == BotAccessChoice::None {
                                    this.live_migration.bot_modal.access_by_path.remove(&path);
                                } else {
                                    this.live_migration
                                        .bot_modal
                                        .access_by_path
                                        .insert(path.clone(), choice);
                                }
                                cx.notify();
                            }))
                        })
                        .child(label)
                };

                grants_card = grants_card.child(
                    row()
                        .w_full()
                        .py(px(8.))
                        .px(px(12.))
                        .gap(px(10.))
                        .items_center()
                        .justify_between()
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink"))
                                .child(proj.name.clone()),
                        )
                        .child(
                            row()
                                .flex_shrink_0()
                                .gap(px(4.))
                                .child(choice_pill(
                                    "none",
                                    t.tr("No access", "无权限"),
                                    BotAccessChoice::None,
                                    p_none,
                                    cx,
                                ))
                                .child(choice_pill(
                                    "read",
                                    t.tr("Read", "只读"),
                                    BotAccessChoice::Read,
                                    p_read,
                                    cx,
                                ))
                                .child(choice_pill(
                                    "write",
                                    t.tr("Write", "读写"),
                                    BotAccessChoice::Write,
                                    p_write,
                                    cx,
                                )),
                        ),
                );
            }
            grants_col = grants_col.child(grants_card);
        }
        pane = pane.child(grants_col);

        if let Some(err) = self.live_migration.bot_modal.import_error.as_deref() {
            pane = pane.child(notice_banner(
                true,
                t.tr("Bot import failed", "导入 Bot 失败"),
                migration_error_label(err, t),
                t,
            ));
        }

        pane
    }
}
