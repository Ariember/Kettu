//! Centered 640px 3-stage Migration Wizard (`migration-wizard.tsx`):
//! 1. On-demand download, SHA-256 verification & isolated read-only scan (cancelable)
//! 2. Review & confirm with native right-aligned `switch_btn` toggles (repo init scripts OFF by default)
//! 3. Idempotent completion receipt with automatic cache cleanup & expandable skipped details

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, SharedString, Window, div, px};

use crate::Workbench;
use crate::settings::controls::{
    PillTone, card, primary_btn, primary_btn_small, secondary_btn, secondary_btn_small,
    status_pill, switch_btn,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, dialog_shadow, icon, row, scrollbar, sheet};

use super::view::{modal_backdrop, notice_banner};
use super::{
    WireMigrationPreview, WireMigrationReceipt, WireSkippedItem, WizardOrigin, WizardStage,
    WizardState, format_bytes, migration_error_label, source_label,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepState {
    Pending,
    Active,
    Done,
    Error,
}

fn localized_skip_reason(item: &WireSkippedItem, t: Theme) -> String {
    match item.category.as_str() {
        "credential" => t
            .tr(
                "Left out because it holds or points to sign-in details.",
                "包含或指向登录凭据，未导入。",
            )
            .to_owned(),
        "secret-memory" => t
            .tr(
                "Left out because it may contain a password or key.",
                "可能含有密码或密钥，未导入。",
            )
            .to_owned(),
        "auth-home" => t
            .tr(
                "Left out because it is a sign-in folder.",
                "这是存放登录信息的文件夹，未导入。",
            )
            .to_owned(),
        "symlink-escape" => t
            .tr(
                "Left out because it is a link or points outside the chosen folder or package.",
                "这是链接，或指向所选文件夹或包之外，未导入。",
            )
            .to_owned(),
        _ => item.reason.clone(),
    }
}

fn summarize_skipped(items: &[WireSkippedItem]) -> String {
    let head: Vec<&str> = items.iter().take(3).map(|i| i.label.as_str()).collect();
    if items.len() <= 3 {
        head.join(", ")
    } else {
        format!("{} +{}", head.join(", "), items.len() - 3)
    }
}

fn scan_step_line(state: StepState, label: String, t: Theme) -> Div {
    let (ic, color) = match state {
        StepState::Done => (Some("CheckmarkCircle02Icon"), t.c("success")),
        StepState::Active => (Some("RefreshIcon"), t.c("control-on")),
        StepState::Error => (Some("AlertCircleIcon"), t.c("danger")),
        StepState::Pending => (None, t.c("shell-faint")),
    };
    row()
        .w_full()
        .items_center()
        .gap(px(10.))
        .py(px(8.))
        .px(px(14.))
        .child(if let Some(name) = ic {
            icon(name, 15., color).into_any_element()
        } else {
            div()
                .w(px(7.))
                .h(px(7.))
                .mx(px(4.))
                .rounded(px(999.))
                .bg(t.c("border-default"))
                .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(t.ui - 0.5))
                .text_color(match state {
                    StepState::Pending => t.c("shell-faint"),
                    StepState::Error => t.c("danger"),
                    _ => t.c("shell-ink"),
                })
                .child(label),
        )
}

fn receipt_row(first: bool, label: &str, value: String, muted: bool, t: Theme) -> Div {
    row()
        .w_full()
        .py(px(10.))
        .px(px(14.))
        .gap(px(12.))
        .items_center()
        .justify_between()
        .when(!first, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if muted {
                    t.c("shell-muted")
                } else {
                    t.c("shell-strong")
                })
                .child(value),
        )
}

fn receipt_value_parts(
    imported: String,
    failed: usize,
    existing: usize,
    repeated: usize,
    t: Theme,
) -> String {
    let mut parts = vec![imported];
    if failed > 0 {
        parts.push(if t.zh {
            format!("{failed} 个未导入")
        } else {
            format!("{failed} not imported")
        });
    }
    if existing > 0 {
        parts.push(if t.zh {
            format!("{existing} 个已在 Kettu 中")
        } else {
            format!("{existing} already in Kettu")
        });
    }
    if repeated > 0 {
        parts.push(if t.zh {
            format!("{repeated} 个重复")
        } else {
            format!("{repeated} duplicate")
        });
    }
    parts.join(" · ")
}

impl Workbench {
    pub(super) fn render_migration_wizard(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        let wiz = self.live_migration.wizard.clone()?;
        let t = self.theme;
        let narrow = window.viewport_size().width < px(680.);
        let tool_label = wiz
            .preview
            .as_ref()
            .map(|p| p.source_label.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| match &wiz.origin {
                WizardOrigin::Source { source, .. } => source_label(source, t),
                WizardOrigin::Offline { .. } => t.tr("Offline package", "离线包"),
            })
            .to_owned();

        let vh = window.viewport_size().height.as_f32();
        let body_max_h = (vh - 200.).max(180.);
        let content = match wiz.stage {
            WizardStage::Scanning => self.render_wizard_scanning(&wiz, &tool_label, body_max_h, cx),
            WizardStage::Review => {
                if let Some(preview) = wiz.preview.as_ref() {
                    self.render_wizard_review(&wiz, preview, &tool_label, body_max_h, cx)
                } else {
                    self.render_wizard_scanning(&wiz, &tool_label, body_max_h, cx)
                }
            }
            WizardStage::Done => {
                if let Some(receipt) = wiz.receipt.as_ref() {
                    self.render_wizard_done(&wiz, receipt, &tool_label, body_max_h, cx)
                } else {
                    self.render_wizard_scanning(&wiz, &tool_label, body_max_h, cx)
                }
            }
        };

        let modal = sheet(t)
            .w(if narrow {
                px(window.viewport_size().width.as_f32().min(620.) - 24.)
            } else {
                px(640.)
            })
            .max_w_full()
            .max_h(px((vh - 48.).max(320.)))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .overflow_hidden()
            .child(content);

        Some(modal_backdrop("migration-wizard-backdrop", modal, t))
    }

    fn render_wizard_body_scroll(&self, id: &'static str, body: Div, max_h: f32) -> Div {
        let scroll = self.live_migration.wizard_scroll.clone();
        div()
            .relative()
            .w_full()
            .max_h(px(max_h))
            .min_h_0()
            .child(
                div()
                    .id(id)
                    .w_full()
                    .max_h(px(max_h))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .pr(px(SCROLLBAR_WIDTH))
                    .child(body),
            )
            .child(scrollbar("migration-wizard-scrollbar", &scroll, self.theme))
    }

    fn render_wizard_scanning(
        &self,
        wiz: &WizardState,
        tool_label: &str,
        body_max_h: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_offline = matches!(wiz.origin, WizardOrigin::Offline { .. });
        let progress = wiz.progress.as_ref();

        let (dl_state, verify_state, scan_state, percent) = if is_offline {
            (
                StepState::Done,
                StepState::Done,
                if wiz.scan_error.is_some() {
                    StepState::Error
                } else {
                    StepState::Active
                },
                if wiz.scan_error.is_some() {
                    0
                } else {
                    progress.map_or(55, |p| p.percent)
                },
            )
        } else if wiz.scan_error.is_some() {
            match progress.map(|p| p.stage.as_str()) {
                None | Some("downloading") => {
                    (StepState::Error, StepState::Pending, StepState::Pending, 0)
                }
                Some("verifying") => (StepState::Done, StepState::Error, StepState::Pending, 0),
                _ => (StepState::Done, StepState::Done, StepState::Error, 0),
            }
        } else {
            match progress.map(|p| p.stage.as_str()).unwrap_or("downloading") {
                "downloading" => (
                    StepState::Active,
                    StepState::Pending,
                    StepState::Pending,
                    progress.map_or(22, |p| p.percent),
                ),
                "verifying" => (
                    StepState::Done,
                    StepState::Active,
                    StepState::Pending,
                    progress.map_or(62, |p| p.percent),
                ),
                _ => (
                    StepState::Done,
                    StepState::Done,
                    StepState::Active,
                    progress.map_or(82, |p| p.percent),
                ),
            }
        };

        let dl_label = if dl_state != StepState::Error
            && let Some(ver) = progress.and_then(|p| p.version.as_deref())
            && let Some(sz) = progress.and_then(|p| p.size_bytes)
        {
            if t.zh {
                format!("已下载 kettu-migrate.mjs v{ver}（{}）", format_bytes(sz))
            } else {
                format!("Downloaded kettu-migrate.mjs v{ver} ({})", format_bytes(sz))
            }
        } else {
            t.tr(
                "Downloading kettu-migrate.mjs…",
                "正在下载 kettu-migrate.mjs…",
            )
            .to_owned()
        };

        let verify_label = if verify_state != StepState::Error
            && let Some(hash) = progress.and_then(|p| p.sha256_prefix.as_deref())
        {
            if t.zh {
                format!("SHA-256 校验通过（{hash}…）")
            } else {
                format!("SHA-256 verified ({hash}…)")
            }
        } else {
            t.tr("Verifying SHA-256 checksum…", "正在校验 SHA-256 摘要…")
                .to_owned()
        };

        let scan_label = if t.zh {
            format!("正在隔离 Node 只读子进程中扫描 {tool_label} 数据与 Bot 目录…")
        } else {
            format!(
                "Running read-only scan of {tool_label} data in an isolated Node child process…"
            )
        };

        let title = if t.zh {
            format!("准备从 {tool_label} 迁移")
        } else {
            format!("Preparing migration from {tool_label}")
        };

        let bar_pct = (percent.min(100) as f32) / 100.0;
        let retry_origin = wiz.origin.clone();

        col()
            .w_full()
            .child(
                col()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Fetching lightweight read-only script on demand. Kettu bundles zero third-party parsers.",
                                "正按需获取轻量只读脚本，主程序本身不内置第三方解析代码。",
                            )),
                    ),
            )
            .child(self.render_wizard_body_scroll(
                "migration-wizard-scanning-scroll",
                col()
                    .px(px(20.))
                    .py(px(16.))
                    .gap(px(14.))
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded(px(999.))
                            .bg(t.c("shell-hover"))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(bar_pct.max(0.04)))
                                    .rounded(px(999.))
                                    .bg(t.c("control-on")),
                            ),
                    )
                    .child(
                        card(t, true)
                            .mt(px(0.))
                            .child(scan_step_line(dl_state, dl_label, t))
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(t.c("border-subtle"))
                                    .child(scan_step_line(verify_state, verify_label, t)),
                            )
                            .child(
                                div()
                                    .border_t_1()
                                    .border_color(t.c("border-subtle"))
                                    .child(scan_step_line(scan_state, scan_label, t)),
                            ),
                    )
                    .when_some(wiz.scan_error.as_ref(), |el, err| {
                        el.child(
                            col()
                                .gap(px(8.))
                                .child(notice_banner(
                                    true,
                                    t.tr("Migration scan failed", "迁移扫描失败"),
                                    migration_error_label(err, t),
                                    t,
                                ))
                                .child(row().justify_end().child(secondary_btn_small(
                                    t,
                                    "migration-wizard-retry",
                                    t.tr("Retry", "重试"),
                                    Some("RefreshIcon"),
                                    cx,
                                    move |this, _, cx| match &retry_origin {
                                        WizardOrigin::Source { source, source_dir } => {
                                            this.open_migration_wizard_source(
                                                source,
                                                source_dir.clone(),
                                                cx,
                                            );
                                        }
                                        WizardOrigin::Offline { target_path } => {
                                            this.open_migration_wizard_offline(
                                                target_path.clone(),
                                                cx,
                                            );
                                        }
                                    },
                                ))),
                        )
                    }),
                body_max_h,
            ))
            .child(
                row()
                    .px(px(20.))
                    .py(px(14.))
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
                                "Read-only mode · source folders untouched",
                                "只读模式 · 不修改原目录",
                            )),
                    )
                    .child(secondary_btn(
                        t,
                        "migration-wizard-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, _, cx| {
                            if let Some(w) = this.live_migration.wizard.take() {
                                this.request_migration_cancel_scan(w.scan_id, cx);
                            }
                            cx.notify();
                        },
                    )),
            )
    }

    fn render_wizard_review(
        &self,
        wiz: &WizardState,
        preview: &WireMigrationPreview,
        tool_label: &str,
        body_max_h: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let s = &preview.summary;
        let applying = wiz.applying;
        let is_empty = s.projects_total == 0
            && s.sessions_total == 0
            && s.bots_total == 0
            && s.repo_init_scripts_count == 0;
        let has_any_selected = (s.projects_total > 0 && wiz.import_projects)
            || (s.sessions_total > 0 && wiz.import_sessions)
            || (s.bots_total > 0 && wiz.import_bots)
            || (s.repo_init_scripts_count > 0 && wiz.import_repo_init_scripts);

        let badge = if let Some(mig) = preview.migrator.as_ref() {
            status_pill(
                t,
                PillTone::Success,
                &format!("v{} · {}", mig.version, format_bytes(mig.size_bytes)),
            )
        } else {
            status_pill(t, PillTone::Success, t.tr("Offline package", "离线迁移包"))
        };

        let title = if t.zh {
            format!("从 {tool_label} 迁移")
        } else {
            format!("Migrate from {tool_label}")
        };
        let subtitle = if t.zh {
            format!("只读扫描完成，不会改动 {tool_label} 原目录、数据库或已有账户配置。")
        } else {
            "Read-only scan complete. Source folders, databases, and existing accounts remain untouched."
                .to_owned()
        };

        let mut body = col().px(px(20.)).py(px(16.)).gap(px(14.));

        if is_empty {
            body = body.child(notice_banner(
                false,
                &if t.zh {
                    format!("未在 {tool_label} 中发现可迁移内容")
                } else {
                    format!("Nothing to migrate from {tool_label}")
                },
                t.tr(
                    "No projects, sessions, Bots, or init scripts were found in the selected directory.",
                    "所选目录中没有检测到项目、历史会话、Bot 或仓库初始化脚本。",
                )
                .to_owned(),
                t,
            ));
        } else {
            if s.projects_total > 0 || s.sessions_total > 0 || s.bots_total > 0 {
                let mut mig_card = card(t, true).mt(px(6.));
                let mut first = true;

                if s.projects_total > 0 {
                    let count_str = if t.zh {
                        format!("{} 个项目", s.projects_total)
                    } else if s.projects_total == 1 {
                        "1 project".to_owned()
                    } else {
                        format!("{} projects", s.projects_total)
                    };
                    let mut notes = Vec::new();
                    if s.projects_already_added > 0 {
                        notes.push(if t.zh {
                            format!("{} 个已在侧边栏，将跳过", s.projects_already_added)
                        } else {
                            format!("{} already in sidebar, will skip", s.projects_already_added)
                        });
                    }
                    if s.projects_repeated > 0 {
                        notes.push(if t.zh {
                            format!("{} 个重复，将跳过", s.projects_repeated)
                        } else {
                            format!("{} duplicate, will skip", s.projects_repeated)
                        });
                    }
                    let names = s
                        .project_names
                        .iter()
                        .take(5)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ");
                    let desc = if s.external_worktrees_count > 0 {
                        if t.zh {
                            format!(
                                "{names}（自动识别并保留 {} 个外部 worktree）",
                                s.external_worktrees_count
                            )
                        } else {
                            format!(
                                "{names} (auto-detected & preserved {} external worktrees)",
                                s.external_worktrees_count
                            )
                        }
                    } else {
                        names
                    };
                    mig_card = mig_card.child(
                        row()
                            .w_full()
                            .py(px(10.))
                            .px(px(14.))
                            .gap(px(14.))
                            .items_center()
                            .justify_between()
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(t.ui - 0.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(count_str),
                                            )
                                            .when(!notes.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .text_size(px(t.ui - 1.5))
                                                        .text_color(t.c("shell-faint"))
                                                        .child(format!("({})", notes.join(" · "))),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(desc),
                                    ),
                            )
                            .child(switch_btn(
                                t,
                                "migration-switch-projects",
                                wiz.import_projects,
                                applying,
                                cx,
                                |this, _, cx| {
                                    if let Some(w) = this.live_migration.wizard.as_mut() {
                                        w.import_projects = !w.import_projects;
                                    }
                                    cx.notify();
                                },
                            )),
                    );
                    first = false;
                }

                if s.sessions_total > 0 {
                    let count_str = if t.zh {
                        format!("{} 条历史会话", s.sessions_total)
                    } else {
                        format!("{} sessions", s.sessions_total)
                    };
                    mig_card = mig_card.child(
                        row()
                            .w_full()
                            .py(px(10.))
                            .px(px(14.))
                            .gap(px(14.))
                            .items_center()
                            .justify_between()
                            .when(!first, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(t.ui - 0.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(count_str),
                                            )
                                            .when(s.sessions_native_count > 0, |el| {
                                                let lbl = if t.zh {
                                                    format!("{} 原生热接续", s.sessions_native_count)
                                                } else {
                                                    format!("{} native resume", s.sessions_native_count)
                                                };
                                                el.child(status_pill(t, PillTone::Success, &lbl))
                                            })
                                            .when(s.sessions_replica_count > 0, |el| {
                                                let lbl = if t.zh {
                                                    format!("{} 副本续聊", s.sessions_replica_count)
                                                } else {
                                                    format!("{} seed replica", s.sessions_replica_count)
                                                };
                                                el.child(status_pill(t, PillTone::Neutral, &lbl))
                                            })
                                            .when(s.sessions_already_imported > 0, |el| {
                                                let note = if t.zh {
                                                    format!("（{} 条已导入，将跳过）", s.sessions_already_imported)
                                                } else {
                                                    format!("({} already imported, will skip)", s.sessions_already_imported)
                                                };
                                                el.child(
                                                    div()
                                                        .text_size(px(t.ui - 1.5))
                                                        .text_color(t.c("shell-faint"))
                                                        .child(note),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(t.tr(
                                                "Preserves original working directories for resume; never added to Kettu auto-cleanup.",
                                                "保留原始执行目录用于续接，绝不纳入 Kettu 自动清理范围。",
                                            )),
                                    ),
                            )
                            .child(switch_btn(
                                t,
                                "migration-switch-sessions",
                                wiz.import_sessions,
                                applying,
                                cx,
                                |this, _, cx| {
                                    if let Some(w) = this.live_migration.wizard.as_mut() {
                                        w.import_sessions = !w.import_sessions;
                                    }
                                    cx.notify();
                                },
                            )),
                    );
                    first = false;
                }

                if s.bots_total > 0 {
                    let bot_names = s
                        .bot_names
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ");
                    let head_str = if t.zh {
                        format!("{} 个 Bot：{bot_names}", s.bots_total)
                    } else {
                        format!("{} Bots: {bot_names}", s.bots_total)
                    };
                    let bot_desc = if t.zh {
                        format!(
                            "SOUL.md → ROLE.md、{} 条干净记忆、{} 个 Skill 提示；默认新建独立 Bot，不授权项目",
                            s.bot_memories_count, s.bot_skill_refs_count
                        )
                    } else {
                        format!(
                            "SOUL.md → ROLE.md · {} clean memories · {} skill hints · creates standalone Bots with no project access",
                            s.bot_memories_count, s.bot_skill_refs_count
                        )
                    };
                    mig_card = mig_card.child(
                        row()
                            .w_full()
                            .py(px(10.))
                            .px(px(14.))
                            .gap(px(14.))
                            .items_center()
                            .justify_between()
                            .when(!first, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(t.ui - 0.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(head_str),
                                            )
                                            .when(s.bot_paused_routines_count > 0, |el| {
                                                let lbl = if t.zh {
                                                    format!(
                                                        "{} 条定时默认暂停",
                                                        s.bot_paused_routines_count
                                                    )
                                                } else {
                                                    format!(
                                                        "{} routines paused by default",
                                                        s.bot_paused_routines_count
                                                    )
                                                };
                                                el.child(status_pill(t, PillTone::Warning, &lbl))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(bot_desc),
                                    ),
                            )
                            .child(switch_btn(
                                t,
                                "migration-switch-bots",
                                wiz.import_bots,
                                applying,
                                cx,
                                |this, _, cx| {
                                    if let Some(w) = this.live_migration.wizard.as_mut() {
                                        w.import_bots = !w.import_bots;
                                    }
                                    cx.notify();
                                },
                            )),
                    );
                }

                body = body.child(
                    col()
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(t.ui - 1.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-muted"))
                                        .child(t.tr(
                                            "Will migrate (switches choose what to bring)",
                                            "将迁移（开关决定要带来的内容）",
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("Auto-deduplicated", "已自动去重")),
                                ),
                        )
                        .child(mig_card),
                );
            }

            if s.repo_init_scripts_count > 0 || s.skipped_count > 0 {
                let mut review_col = col().gap(px(8.)).child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Review or skipped", "需要审阅或已跳过")),
                );

                if s.repo_init_scripts_count > 0 {
                    let files = s
                        .repo_init_script_filenames
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ");
                    let preview_txt = s
                        .repo_init_script_previews
                        .first()
                        .or_else(|| s.repo_init_script_filenames.first())
                        .cloned()
                        .unwrap_or_default();
                    let head_str = if t.zh {
                        format!("{} 份仓库初始化脚本（{files}）", s.repo_init_scripts_count)
                    } else {
                        format!("{} repo init scripts ({files})", s.repo_init_scripts_count)
                    };
                    let desc_str = if t.zh {
                        format!("{preview_txt} · 开启后仅保存配置，迁移期间不会运行")
                    } else {
                        format!(
                            "{preview_txt} · Enabling only saves config; never runs commands during migration"
                        )
                    };
                    review_col = review_col.child(
                        card(t, true).mt(px(0.)).child(
                            row()
                                .w_full()
                                .py(px(10.))
                                .px(px(14.))
                                .gap(px(14.))
                                .items_center()
                                .justify_between()
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(3.))
                                        .child(
                                            row()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .text_size(px(t.ui - 0.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("shell-strong"))
                                                        .child(head_str),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    PillTone::Warning,
                                                    t.tr("Off by default", "默认关闭"),
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 1.))
                                                .text_color(t.c("shell-muted"))
                                                .child(desc_str),
                                        ),
                                )
                                .child(switch_btn(
                                    t,
                                    "migration-switch-init-scripts",
                                    wiz.import_repo_init_scripts,
                                    applying,
                                    cx,
                                    |this, _, cx| {
                                        if let Some(w) = this.live_migration.wizard.as_mut() {
                                            w.import_repo_init_scripts =
                                                !w.import_repo_init_scripts;
                                        }
                                        cx.notify();
                                    },
                                )),
                        ),
                    );
                }

                if s.skipped_count > 0 {
                    let items = summarize_skipped(&s.skipped_items);
                    let shield_text = if t.zh {
                        format!("已自动跳过 {} 项敏感内容：{items}。", s.skipped_count)
                    } else {
                        format!(
                            "Automatically skipped {} sensitive items: {items}.",
                            s.skipped_count
                        )
                    };
                    review_col = review_col.child(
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
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-text"))
                                    .child(shield_text),
                            ),
                    );
                }
                body = body.child(review_col);
            }
        }

        if let Some(err) = wiz.apply_error.as_ref() {
            body = body.child(notice_banner(
                true,
                t.tr("Migration failed", "写入迁移数据失败"),
                migration_error_label(err, t),
                t,
            ));
        }

        let footer_note = if let Some(mig) = preview.migrator.as_ref() {
            if t.zh {
                format!(
                    "完成后自动清理迁移器缓存（{}）",
                    format_bytes(mig.size_bytes)
                )
            } else {
                format!(
                    "Migrator cache is cleared automatically when finished ({})",
                    format_bytes(mig.size_bytes)
                )
            }
        } else {
            t.tr(
                "Migrator cache is cleared automatically when finished",
                "完成后自动清理迁移器缓存",
            )
            .to_owned()
        };

        col()
            .w_full()
            .child(
                row()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .gap(px(12.))
                    .items_start()
                    .justify_between()
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(subtitle),
                            ),
                    )
                    .child(badge),
            )
            .child(self.render_wizard_body_scroll(
                "migration-wizard-review-scroll",
                body,
                body_max_h,
            ))
            .child(
                row()
                    .px(px(20.))
                    .py(px(14.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(footer_note),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap(px(8.))
                            .child(secondary_btn(
                                t,
                                "migration-review-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                cx,
                                |this, _, cx| {
                                    if this
                                        .live_migration
                                        .wizard
                                        .as_ref()
                                        .is_some_and(|w| !w.applying)
                                    {
                                        this.live_migration.wizard = None;
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(primary_btn_small(
                                t,
                                "migration-review-confirm",
                                if applying {
                                    t.tr("Migrating…", "迁移中…")
                                } else {
                                    t.tr("Confirm migration", "确认迁移")
                                },
                                !applying && has_any_selected,
                                cx,
                                |this, _, cx| {
                                    this.request_migration_wizard_apply(cx);
                                    cx.notify();
                                },
                            )),
                    ),
            )
    }

    fn render_wizard_done(
        &self,
        wiz: &WizardState,
        receipt: &WireMigrationReceipt,
        tool_label: &str,
        body_max_h: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut not_imported: Vec<(Option<String>, String)> = Vec::new();
        for w in &receipt.warnings {
            not_imported.push((w.label.clone(), w.message.clone()));
        }
        for item in &receipt.skipped_items {
            not_imported.push((Some(item.label.clone()), localized_skip_reason(item, t)));
        }

        let proj_val = receipt_value_parts(
            if t.zh {
                format!("{} 个", receipt.projects_added)
            } else {
                receipt.projects_added.to_string()
            },
            receipt.projects_failed,
            receipt.projects_skipped,
            receipt.projects_repeated,
            t,
        );

        let sess_imported = if receipt.sessions_imported > 0 {
            if t.zh {
                format!(
                    "{} 条（{} 热接续 · {} 副本）",
                    receipt.sessions_imported,
                    receipt.sessions_native_imported,
                    receipt.sessions_replica_imported
                )
            } else {
                format!(
                    "{} ({} native resume · {} seed replica)",
                    receipt.sessions_imported,
                    receipt.sessions_native_imported,
                    receipt.sessions_replica_imported
                )
            }
        } else if t.zh {
            "0 个".to_owned()
        } else {
            "0".to_owned()
        };
        let sess_val = receipt_value_parts(
            sess_imported,
            receipt.sessions_failed,
            receipt.sessions_skipped,
            0,
            t,
        );

        let mut receipt_card = card(t, true)
            .mt(px(0.))
            .child(receipt_row(
                true,
                t.tr("Projects added", "新增项目"),
                proj_val,
                false,
                t,
            ))
            .child(receipt_row(
                false,
                t.tr("Sessions imported", "导入历史会话"),
                sess_val,
                false,
                t,
            ));

        if receipt.bots_created > 0 {
            let bot_val = if receipt.bot_routines_created_paused > 0 {
                if t.zh {
                    format!("{} 个（定时规则保持暂停）", receipt.bots_created)
                } else {
                    format!("{} (routines paused)", receipt.bots_created)
                }
            } else if t.zh {
                format!("{} 个", receipt.bots_created)
            } else {
                receipt.bots_created.to_string()
            };
            receipt_card = receipt_card.child(receipt_row(
                false,
                t.tr("Standalone Bots created", "新建独立 Bot"),
                bot_val,
                false,
                t,
            ));
        }

        if receipt.repo_init_scripts_saved > 0 {
            let script_val = if t.zh {
                format!(
                    "{} 份（仅保存配置，未运行）",
                    receipt.repo_init_scripts_saved
                )
            } else {
                format!(
                    "{} (saved only, not executed)",
                    receipt.repo_init_scripts_saved
                )
            };
            receipt_card = receipt_card.child(receipt_row(
                false,
                t.tr("Repo init scripts saved", "保存初始化脚本"),
                script_val,
                false,
                t,
            ));
        }

        let skipped_val = if t.zh {
            format!("{} 项（凭据与疑似密钥记忆）", receipt.skipped_items.len())
        } else {
            format!(
                "{} (credentials & secret-flagged memories)",
                receipt.skipped_items.len()
            )
        };
        receipt_card = receipt_card.child(receipt_row(
            false,
            t.tr("Sensitive items skipped", "跳过敏感项"),
            skipped_val,
            true,
            t,
        ));

        let done_title = if t.zh {
            format!("已完成从 {tool_label} 迁移")
        } else {
            format!("Migration from {tool_label} complete")
        };
        let footer_note = if t.zh {
            format!("原 {tool_label} 目录未做任何修改")
        } else {
            format!("Original {tool_label} folder was not modified")
        };

        col()
            .w_full()
            .child(
                col()
                    .px(px(20.))
                    .pt(px(18.))
                    .pb(px(14.))
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("CheckmarkCircle02Icon", 19., t.c("success")))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(done_title),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .text_color(t.c("shell-muted"))
                            .child(if receipt.cache_cleared {
                                t.tr(
                                    "All data was written idempotently into Kettu and the local migrator cache was cleared.",
                                    "所有数据已幂等写入 Kettu，并已自动清理本地迁移器缓存。",
                                )
                            } else {
                                t.tr(
                                    "All selected data was written idempotently into Kettu.",
                                    "所有已选数据已幂等写入 Kettu。",
                                )
                            }),
                    ),
            )
            .child(self.render_wizard_body_scroll(
                "migration-wizard-done-scroll",
                col()
                    .px(px(20.))
                    .py(px(16.))
                    .gap(px(12.))
                    .child(receipt_card)
                    .when(wiz.show_skipped_details && !not_imported.is_empty(), |el| {
                        let mut list = col()
                            .w_full()
                            .p(px(10.))
                            .gap(px(6.))
                            .rounded(px(8.))
                            .bg(t.c("shell-hover"))
                            .border_1()
                            .border_color(t.c("border-subtle"));
                        for (lbl, reason) in not_imported.iter().take(20) {
                            list = list.child(
                                col()
                                    .gap(px(1.))
                                    .when_some(lbl.as_ref(), |c, l| {
                                        c.child(
                                            div()
                                                .text_size(px(t.ui - 1.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .child(l.clone()),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(reason.clone()),
                                    ),
                            );
                        }
                        el.child(list)
                    })
                    .when(!receipt.errors.is_empty(), |el| {
                        el.child(notice_banner(
                            false,
                            t.tr("Some items could not be imported", "部分条目未能导入"),
                            receipt.errors.iter().take(3).cloned().collect::<Vec<_>>().join(" · "),
                            t,
                        ))
                    }),
                body_max_h,
            ))
            .child(
                row()
                    .px(px(20.))
                    .py(px(14.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(footer_note),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .when(!not_imported.is_empty(), |el| {
                                el.child(secondary_btn(
                                    t,
                                    "migration-done-toggle-skipped",
                                    if wiz.show_skipped_details {
                                        t.tr("Hide skipped items", "收起跳过详情")
                                    } else {
                                        t.tr("View skipped items", "查看跳过详情")
                                    },
                                    None,
                                    cx,
                                    |this, _, cx| {
                                        if let Some(w) = this.live_migration.wizard.as_mut() {
                                            w.show_skipped_details = !w.show_skipped_details;
                                        }
                                        cx.notify();
                                    },
                                ))
                            })
                            .child(primary_btn(
                                t,
                                "migration-done-close",
                                t.tr("Done", "完成"),
                                None,
                                cx,
                                |this, _, cx| {
                                    this.live_migration.wizard = None;
                                    this.request_migration_detect(cx);
                                    cx.notify();
                                },
                            )),
                    ),
            )
    }
}
