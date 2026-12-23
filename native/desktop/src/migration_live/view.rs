//! Settings › Import & Migration overview view (`migration-section.tsx` / `migration-rows.tsx`).
//! Responsive across narrow and wide windows, light and dark themes, and EN / zh-CN copy.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, MouseButton, SharedString, Stateful, Window, div, px};

use crate::Workbench;
use crate::settings::SectionId;
use crate::settings::controls::{
    PillTone, card, disabled_secondary_btn_small, first_group_head, group_head, page_header,
    primary_btn_small, secondary_btn_small, status_pill,
};
use crate::ui::{Theme, col, icon, row};

use super::{format_bytes, migration_error_label};

pub(super) fn modal_backdrop(id: &'static str, content: Div, t: Theme) -> AnyElement {
    let dim = if t.dark {
        gpui::black().opacity(0.56)
    } else {
        gpui::black().opacity(0.32)
    };
    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.))
        .bg(dim)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content)
        .into_any_element()
}

pub(super) fn notice_banner(tone_error: bool, title: &str, body: String, t: Theme) -> Div {
    let (bg, border, ink, ic) = if tone_error {
        (
            t.c("danger").opacity(if t.dark { 0.14 } else { 0.08 }),
            t.c("danger").opacity(0.34),
            t.c("danger"),
            "AlertCircleIcon",
        )
    } else {
        (
            t.c("settings-warn-bg"),
            t.c("settings-warn-ink").opacity(0.32),
            t.c("settings-warn-ink"),
            "Alert02Icon",
        )
    };
    row()
        .w_full()
        .items_start()
        .gap(px(10.))
        .p(px(12.))
        .rounded(px(10.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(icon(ic, 16., ink))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink)
                        .child(SharedString::from(title.to_owned())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(18.))
                        .text_color(t.c("shell-text"))
                        .child(body),
                ),
        )
}

fn source_monogram(source: &str) -> &'static str {
    match source {
        "orca" => "O",
        "t3" => "T3",
        "paseo" => "P",
        _ => "M",
    }
}

fn source_description(source: &str, t: Theme) -> &'static str {
    match source {
        "orca" => t.tr(
            "Projects, worktree history sessions, Bot personas (SOUL.md) and Markdown memories",
            "项目、Worktree 历史会话、Bot 人设 (SOUL.md) 与 Markdown 记忆",
        ),
        "t3" => t.tr(
            "Project list, ~/.t3/worktrees attribution and thread transcripts",
            "项目列表、~/.t3/worktrees 归属与线程消息记录",
        ),
        "paseo" => t.tr(
            "Projects, workspaces and Agent session configs; pick a folder to scan manually",
            "项目、工作区与各 Agent 会话配置，可手动指定目录扫描",
        ),
        _ => "",
    }
}

fn source_display_name(source: &str) -> &'static str {
    match source {
        "orca" => "Orca",
        "t3" => "T3 Code",
        "paseo" => "Paseo",
        _ => "Workbench",
    }
}

fn source_row_id(source: &str) -> &'static str {
    match source {
        "orca" => "migration-orca",
        "t3" => "migration-t3",
        "paseo" => "migration-paseo",
        _ => "migration-orca",
    }
}

struct WorkbenchRowProps {
    first: bool,
    source_id: &'static str,
    detected: bool,
    is_primary: bool,
    focused: bool,
    hint: Option<String>,
    narrow: bool,
    picking: bool,
    remote: bool,
}

impl Workbench {
    pub(super) fn render_migration_page_body(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let narrow = window.viewport_size().width < px(720.);
        let detecting = self.live_migration.detecting;
        let picking = self.live_migration.picking;
        let remote = self.is_remote_workspace();

        let refresh_btn = secondary_btn_small(
            t,
            "migration-refresh-btn",
            if detecting {
                t.tr("Scanning…", "检测中…")
            } else {
                t.tr("Refresh", "刷新")
            },
            Some("RefreshIcon"),
            cx,
            |this, _, cx| {
                if !this.live_migration.detecting {
                    this.refresh_migration(cx);
                }
            },
        );

        let mut body = col()
            .w_full()
            .child(
                row()
                    .w_full()
                    .items_start()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().child(page_header(
                        t,
                        t.tr("Import & Migration", "导入与迁移"),
                        t.tr(
                            "Bring projects, CLI sessions, and Bots into Kettu in read-only mode without modifying original folders.",
                            "以只读方式将项目、CLI 历史会话与 Bot 迁入 Kettu，不改动原目录与原配置。",
                        ),
                    )))
                    .child(refresh_btn),
            );

        if let Some(err) = self.live_migration.detect_error.clone() {
            body = body.child(div().mt(px(16.)).child(notice_banner(
                true,
                t.tr("Detection failed", "目录检测失败"),
                migration_error_label(&err, t),
                t,
            )));
        }

        // Group 1: Migrate from other coding workbenches (Orca / T3 Code / Paseo)
        let primary = self.live_migration.primary_detected_source();
        let focused_source = self.live_migration.focused_source.clone();
        let mut workbenches_card = card(t, false);
        for (idx, source_id) in ["orca", "t3", "paseo"].iter().enumerate() {
            let detected_item = self.live_migration.detected_source(source_id).cloned();
            let detected = detected_item.as_ref().is_some_and(|s| s.detected);
            let is_primary = primary == Some(*source_id);
            let focused = focused_source.as_deref() == Some(*source_id);
            let hint = detected_item.and_then(|s| s.summary_hint);
            workbenches_card = workbenches_card.child(self.render_workbench_row(
                WorkbenchRowProps {
                    first: idx == 0,
                    source_id,
                    detected,
                    is_primary,
                    focused,
                    hint,
                    narrow,
                    picking,
                    remote,
                },
                cx,
            ));
        }

        body = body
            .child(first_group_head(
                t,
                t.tr(
                    "Migrate from other coding workbenches",
                    "从其他编码工作台迁移",
                ),
                None,
                None,
                None,
            ))
            .child(workbenches_card);

        // Group 2: Offline packages & standard folders
        let offline_card =
            card(t, false).child(self.render_offline_row(narrow, picking, remote, cx));
        body = body
            .child(group_head(
                t,
                t.tr("Offline packages & standard folders", "离线包与标准目录"),
                None,
                None,
                None,
            ))
            .child(offline_card);

        // Group 3: Local CLI sessions & other settings
        let cli_and_other_card = card(t, false)
            .child(self.render_cli_sessions_nav_row(narrow, cx))
            .child(self.render_other_settings_row(narrow, cx));
        body = body
            .child(group_head(
                t,
                t.tr(
                    "Local CLI sessions & other settings",
                    "本机 CLI 会话与其他配置",
                ),
                None,
                None,
                None,
            ))
            .child(cli_and_other_card);

        // Group 4: On-demand migrator cache
        let cache_card = card(t, false).child(self.render_cache_row(narrow, cx));
        body.child(group_head(
            t,
            t.tr("On-demand migrator cache", "按需迁移器缓存"),
            None,
            None,
            None,
        ))
        .child(cache_card)
    }

    fn render_workbench_row(
        &self,
        props: WorkbenchRowProps,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let WorkbenchRowProps {
            first,
            source_id,
            detected,
            is_primary,
            focused,
            hint,
            narrow,
            picking,
            remote,
        } = props;
        let t = self.theme;
        let row_id = source_row_id(source_id);
        let name = source_display_name(source_id);
        let desc = match hint {
            Some(h) if !h.trim().is_empty() => {
                format!("{} · {}", source_description(source_id, t), h)
            }
            _ => source_description(source_id, t).to_owned(),
        };

        let tile = row()
            .w(px(32.))
            .h(px(32.))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(t.c("shell-hover"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("shell-strong"))
            .child(source_monogram(source_id));

        let head = row()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(name),
            )
            .child(status_pill(
                t,
                if detected {
                    PillTone::Success
                } else {
                    PillTone::Neutral
                },
                if detected {
                    t.tr("Detected", "已检测到目录")
                } else {
                    t.tr("Not detected", "未检测到")
                },
            ));

        let text_col = col().flex_1().min_w_0().gap(px(3.)).child(head).child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(desc),
        );

        let left = row()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(12.))
            .child(tile)
            .child(text_col);

        let mut controls = row().flex_shrink_0().flex_wrap().items_center().gap(px(8.));
        if detected {
            let migrate_id = SharedString::from(format!("migration-start-{source_id}"));
            let migrate_label = t.tr("Migrate…", "迁移…");
            let btn = if is_primary {
                primary_btn_small(
                    t,
                    migrate_id,
                    migrate_label,
                    !picking,
                    cx,
                    move |this, _, cx| {
                        this.open_migration_wizard_source(source_id, None, cx);
                    },
                )
            } else {
                secondary_btn_small(
                    t,
                    migrate_id,
                    migrate_label,
                    None,
                    cx,
                    move |this, _, cx| {
                        this.open_migration_wizard_source(source_id, None, cx);
                    },
                )
            };
            controls = controls.child(btn);
        }

        if !remote {
            let folder_id = SharedString::from(format!("migration-pick-dir-{source_id}"));
            let folder_label = t.tr("Choose folder…", "指定目录…");
            let folder_btn = if picking {
                disabled_secondary_btn_small(t, folder_id, folder_label)
            } else {
                secondary_btn_small(
                    t,
                    folder_id,
                    folder_label,
                    Some("Folder01Icon"),
                    cx,
                    move |this, _, cx| {
                        this.pick_migration_path(
                            false,
                            true,
                            move |this, picked, cx| {
                                this.open_migration_wizard_source(source_id, Some(picked), cx);
                            },
                            cx,
                        );
                    },
                )
            };
            if !detected || !narrow {
                controls = controls.child(folder_btn);
            }
        }

        let inner = if narrow {
            col()
                .w_full()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(left)
                .child(controls)
        } else {
            row()
                .w_full()
                .min_h(px(64.))
                .py(px(11.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(16.))
                .items_center()
                .justify_between()
                .child(left)
                .child(controls)
        };

        let decorated = inner
            .when(focused, |el| el.bg(t.c("control-on-tint").opacity(0.55)))
            .id(row_id);
        self.settings
            .row_state()
            .apply(decorated, row_id, t, first, name)
    }

    fn render_offline_row(
        &self,
        narrow: bool,
        picking: bool,
        remote: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let text = col()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr(
                        "Import standard migration folder or Bot export (.zip)",
                        "导入标准迁移目录或 Bot 导出包",
                    )),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Supports Kettu Bot export .zip, kettu-migration.json folders, or folders containing ROLE.md / SOUL.md.",
                        "支持 Kettu Bot 导出 .zip、kettu-migration.json 标准目录或含 ROLE.md / SOUL.md 的文件夹。",
                    )),
            );

        let file_btn = if picking || remote {
            disabled_secondary_btn_small(
                t,
                "migration-offline-file",
                t.tr("Choose file…", "选择文件…"),
            )
        } else {
            secondary_btn_small(
                t,
                "migration-offline-file",
                t.tr("Choose file…", "选择文件…"),
                Some("Archive01Icon"),
                cx,
                |this, _, cx| {
                    this.pick_migration_path(
                        true,
                        false,
                        |this, picked, cx| {
                            this.open_migration_wizard_offline(picked, cx);
                        },
                        cx,
                    );
                },
            )
        };

        let folder_btn = if picking || remote {
            disabled_secondary_btn_small(
                t,
                "migration-offline-folder",
                t.tr("Choose folder…", "选择目录…"),
            )
        } else {
            secondary_btn_small(
                t,
                "migration-offline-folder",
                t.tr("Choose folder…", "选择目录…"),
                Some("Folder01Icon"),
                cx,
                |this, _, cx| {
                    this.pick_migration_path(
                        false,
                        true,
                        |this, picked, cx| {
                            this.open_migration_wizard_offline(picked, cx);
                        },
                        cx,
                    );
                },
            )
        };

        let bot_btn = secondary_btn_small(
            t,
            "migration-open-import-bot",
            t.tr("Import Bot…", "导入 Bot…"),
            None,
            cx,
            |this, _, cx| {
                this.open_migration_import_bot(None, cx);
            },
        );

        let controls = row()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(file_btn)
            .child(folder_btn)
            .child(bot_btn);

        let inner = if narrow {
            col()
                .w_full()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(text)
                .child(controls)
        } else {
            row()
                .w_full()
                .min_h(px(64.))
                .py(px(11.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(16.))
                .items_center()
                .justify_between()
                .child(text)
                .child(controls)
        };
        self.settings.row_state().apply(
            inner.id("migration-offline"),
            "migration-offline",
            t,
            true,
            t.tr(
                "Import standard migration folder or Bot export (.zip)",
                "导入标准迁移目录或 Bot 导出包",
            ),
        )
    }

    fn render_cli_sessions_nav_row(
        &self,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let item = row()
            .id("migration-cli-sessions")
            .w_full()
            .min_h(px(60.))
            .py(px(11.))
            .pl(px(if narrow { 14. } else { 16. }))
            .pr(px(12.))
            .gap(px(16.))
            .items_center()
            .justify_between()
            .cursor_pointer()
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_migration_cli_sessions(None, false, window, cx);
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Import local CLI sessions", "导入本机 CLI 会话")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Discover and hot-resume history from Claude Code, Codex, OpenCode, ZCode and 16+ tools",
                                "Claude Code、Codex、OpenCode、ZCode 等 16+ 工具历史直接发现与热接续",
                            )),
                    ),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Open", "打开")),
                    )
                    .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
            );
        self.settings
            .row_state()
            .apply(
                item,
                "migration-cli-sessions",
                t,
                true,
                t.tr("Import local CLI sessions", "导入本机 CLI 会话"),
            )
            .into_any_element()
    }

    fn open_migration_mcp_servers(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !self.page_available(crate::Page::Marketplace) {
            return;
        }
        if self.overlay == Some(crate::actions::Overlay::Settings) {
            self.close_settings(window, cx);
        }
        self.navigate(crate::Page::Marketplace, window, cx);
        self.catalog.market_space = crate::catalog::MarketSpace::Installed;
        self.catalog.discover_kind = crate::catalog::MarketKindFilter::Mcp;
        self.catalog.market_view = crate::catalog::MarketSubView::Directory;
        if self.live.is_some() {
            self.close_live_market_detail(cx);
            self.live_market.space = Some(crate::catalog::MarketSpace::Installed);
            self.live_market.discover_kind = Some(crate::catalog::MarketKindFilter::Mcp);
            self.live_market.expanded_section = None;
        }
        cx.notify();
    }

    fn render_other_settings_row(
        &self,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let text = col()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr(
                        "MCP servers / Claude memories / Browser profiles",
                        "MCP 服务器 / Claude 记忆 / 浏览器登录态",
                    )),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Manage in their existing Settings sections without duplicating config",
                        "前往各自原有设置分区管理，不重复搬运",
                    )),
            );

        let nav_buttons = row()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(secondary_btn_small(
                t,
                "migration-nav-mcp",
                t.tr("MCP servers", "MCP 服务器"),
                None,
                cx,
                |this, window, cx| {
                    this.open_migration_mcp_servers(window, cx);
                },
            ))
            .child(secondary_btn_small(
                t,
                "migration-nav-memory",
                t.tr("Claude memories", "Claude 记忆"),
                None,
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Memory);
                    cx.notify();
                },
            ))
            .child(secondary_btn_small(
                t,
                "migration-nav-browser",
                t.tr("Browser profiles", "浏览器登录态"),
                None,
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Browser);
                    cx.notify();
                },
            ));

        let inner = if narrow {
            col()
                .w_full()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(text)
                .child(nav_buttons)
        } else {
            row()
                .w_full()
                .min_h(px(62.))
                .py(px(11.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(16.))
                .items_center()
                .justify_between()
                .child(text)
                .child(nav_buttons)
        };
        self.settings.row_state().apply(
            inner.id("migration-other-settings"),
            "migration-other-settings",
            t,
            false,
            t.tr(
                "MCP servers / Claude memories / Browser profiles",
                "MCP 服务器 / Claude 记忆 / 浏览器登录态",
            ),
        )
    }

    fn render_cache_row(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let cache = &self.live_migration.cache;
        let checking = self.live_migration.checking_cache;
        let clearing = self.live_migration.clearing_cache;

        let title = if cache.cached
            && let Some(ver) = cache.version.as_deref()
        {
            row()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(format!(
                            "kettu-migrate v{ver} ({})",
                            format_bytes(cache.size_bytes)
                        )),
                )
                .when(cache.verified, |el| {
                    el.child(status_pill(
                        t,
                        PillTone::Success,
                        t.tr("SHA-256 verified", "SHA-256 已校验"),
                    ))
                })
        } else {
            row().child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("No cached migrator", "暂无本地缓存")),
            )
        };

        let desc = if cache.cached {
            t.tr(
                "Downloaded on demand and verified before execution. Automatically cleared after migration finishes.",
                "按需下载并在执行前经 SHA-256 严格校验，迁移完成后自动清理。",
            )
        } else {
            t.tr(
                "Downloaded on demand (~30 KB) when you start a migration and cleared automatically when finished.",
                "仅在点击迁移时按需下载（~30 KB），迁移完成后会自动清理。",
            )
        };

        let check_label = if checking {
            t.tr("Checking…", "检查中…")
        } else {
            t.tr("Check status", "检查状态")
        };

        let check_btn = if checking || clearing {
            disabled_secondary_btn_small(t, "migration-check-cache", check_label)
        } else {
            secondary_btn_small(
                t,
                "migration-check-cache",
                check_label,
                Some("RefreshIcon"),
                cx,
                |this, _, cx| {
                    this.request_migration_cache_status(cx);
                    cx.notify();
                },
            )
        };

        let clear_label = if clearing {
            t.tr("Clearing…", "清理中…")
        } else {
            t.tr("Clear cache", "清理缓存")
        };

        let clear_btn = if !cache.cached || clearing || checking {
            disabled_secondary_btn_small(t, "migration-clear-cache", clear_label)
        } else {
            secondary_btn_small(
                t,
                "migration-clear-cache",
                clear_label,
                Some("Delete02Icon"),
                cx,
                |this, _, cx| {
                    this.request_migration_clear_cache(cx);
                    cx.notify();
                },
            )
        };

        let actions = row()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(check_btn)
            .child(clear_btn);

        let text = col().flex_1().min_w_0().gap(px(3.)).child(title).child(
            div()
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(desc),
        );

        let inner = if narrow {
            col()
                .w_full()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(text)
                .child(actions)
        } else {
            row()
                .w_full()
                .min_h(px(62.))
                .py(px(11.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(16.))
                .items_center()
                .justify_between()
                .child(text)
                .child(actions)
        };
        self.settings.row_state().apply(
            inner.id("migration-cache"),
            "migration-cache",
            t,
            true,
            t.tr("On-demand migrator cache", "按需迁移器缓存"),
        )
    }
}
