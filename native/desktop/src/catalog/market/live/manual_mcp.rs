//! Manual MCP import, discovery, and management UI rendered inside Live Marketplace.
//! Mirrors upstream `McpAddDialog`, `McpImportDialog`, and `McpServerPage` interactions:
//! - Direct paste/input preview & direct client config scan (zero redundant scan confirmation)
//! - Direct one-click Add / Import per previewed row (zero double confirmation)
//! - Instant enable/disable switch per installed server (zero confirmation dialog)
//! - Direct links to endpoint/header editing & OAuth sign-in on installed servers
//! - Single-step confirmation kept only for server removal (matching upstream `UninstallDialog`).

use gpui::prelude::*;
use gpui::{Context, Div, Entity, FontWeight, SharedString, div, px};
use gpui_component::input::InputState;

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, kettu_input,
    status_pill, text_medium, toggle_switch,
};
use crate::market_live::{
    ManualMcpBlocked, ManualMcpCandidateSource, ManualMcpOperation, ManualMcpRequestKind,
    ManualMcpRow, ManualMcpTransport, manual_mcp_blocked_detail, manual_mcp_blocked_label,
    manual_mcp_draft_problem_label, manual_mcp_error_label,
};
use crate::ui::{Theme, col, icon, row};

fn manual_transport_pill(transport: ManualMcpTransport, t: Theme) -> (&'static str, PillTone) {
    match transport {
        ManualMcpTransport::Http => (t.tr("Remote HTTP", "远程 HTTP"), PillTone::Info),
        ManualMcpTransport::Stdio => (t.tr("Local stdio", "本机 stdio"), PillTone::Neutral),
    }
}

fn secret_count_label(count: usize, for_preview: bool, t: Theme) -> String {
    if t.zh {
        if for_preview {
            format!("含 {count} 项密钥（将存宿主钥匙串）")
        } else {
            format!("已存 {count} 项密钥")
        }
    } else if count == 1 {
        if for_preview {
            "1 secret (host keychain)".to_owned()
        } else {
            "1 stored secret".to_owned()
        }
    } else if for_preview {
        format!("{count} secrets (host keychain)")
    } else {
        format!("{count} stored secrets")
    }
}

fn render_target_block(target: &str, blocked: Option<ManualMcpBlocked>, t: Theme) -> Div {
    let is_empty = target.trim().is_empty();
    let display = if !is_empty {
        target.to_owned()
    } else if blocked.is_some() {
        t.tr(
            "Execution target withheld for safety.",
            "出于安全考虑，当前阻断项的运行目标已隐藏。",
        )
        .to_owned()
    } else {
        "—".to_owned()
    };

    div()
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(7.))
        .bg(t.c("bg-code-block"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .when(!is_empty, |el| el.font_family("JetBrains Mono"))
        .text_size(px(11.5))
        .line_height(px(17.))
        .text_color(if is_empty {
            t.c("shell-faint")
        } else {
            t.c("shell-ink")
        })
        .child(display)
}

fn busy_label(kind: ManualMcpRequestKind, t: Theme) -> &'static str {
    match kind {
        ManualMcpRequestKind::List => t.tr("Loading manual MCP servers…", "正在读取手动 MCP 列表…"),
        ManualMcpRequestKind::Preview => t.tr("Parsing MCP configuration…", "正在解析 MCP 配置…"),
        ManualMcpRequestKind::Discover => t.tr(
            "Scanning client MCP configurations…",
            "正在扫描其他客户端的 MCP 配置…",
        ),
        ManualMcpRequestKind::Add => t.tr(
            "Adding MCP server and checking tools…",
            "正在添加 MCP 服务器并检查工具…",
        ),
        ManualMcpRequestKind::Manage(ManualMcpOperation::Enable) => {
            t.tr("Enabling MCP server…", "正在启用 MCP 服务器…")
        }
        ManualMcpRequestKind::Manage(ManualMcpOperation::Disable) => {
            t.tr("Disabling MCP server…", "正在停用 MCP 服务器…")
        }
        ManualMcpRequestKind::Manage(ManualMcpOperation::Remove) => {
            t.tr("Removing MCP server…", "正在移除 MCP 服务器…")
        }
    }
}

impl Workbench {
    pub(super) fn render_live_manual_mcp_entry_slot(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open = self.live_market.manual_mcp.open;
        let title = t.tr(
            "Manual MCP servers (paste, import, or edit)",
            "手动添加与管理 MCP（粘贴、导入或编辑）",
        );
        let subtitle = t.tr(
            "Add an HTTPS endpoint, npx/uvx command, or mcpServers JSON, scan client configs, or configure existing servers.",
            "支持粘贴 HTTPS 接口、npx/uvx 命令或 mcpServers JSON，扫描其他客户端配置，或管理已有手动服务器。",
        );

        card_surface(t)
            .w_full()
            .p(px(14.))
            .border_color(if open {
                t.c("focus")
            } else {
                t.c("border-subtle")
            })
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(220.))
                            .items_start()
                            .gap(px(10.))
                            .child(
                                row()
                                    .w(px(34.))
                                    .h(px(34.))
                                    .rounded(px(9.))
                                    .bg(t.c("bg-subtle"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .justify_center()
                                    .flex_none()
                                    .child(icon("PlugSocketIcon", 16., t.c("shell-ink"))),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(text_medium(title))
                                            .text_color(t.c("shell-ink"))
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(17.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    .child(
                        button_base(
                            id,
                            if open {
                                t.tr("Hide panel", "收起面板")
                            } else {
                                t.tr("Manage manual MCP", "打开手动 MCP")
                            },
                            Some(if open {
                                "Cancel01Icon"
                            } else {
                                "PlugSocketIcon"
                            }),
                            if open {
                                BtnVariant::Secondary
                            } else {
                                BtnVariant::Primary
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.live_market.manual_mcp.open {
                                this.close_live_manual_mcp(cx);
                            } else {
                                this.open_live_manual_mcp(cx);
                            }
                        })),
                    ),
            )
    }

    pub(in crate::catalog::market) fn render_live_manual_mcp_panel(
        &self,
        cx: &mut Context<Self>,
    ) -> Div {
        let input = self.live_market.manual_mcp.paste_input.clone();
        self.render_live_manual_mcp_panel_inner(input.as_ref(), cx)
    }

    fn render_live_manual_mcp_panel_inner(
        &self,
        paste_input: Option<&Entity<InputState>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();
        let heading = t.tr("Manual MCP servers", "手动添加与管理 MCP");

        let mut panel = card_surface(t)
            .w_full()
            .mt(px(4.))
            .p(px(16.))
            .gap(px(12.))
            .shadow(float_shadow(t))
            .border_color(t.c("border-default"));

        // Header row
        let mut header_actions = row().flex_wrap().gap(px(6.));
        if state.candidates_source.is_none() {
            header_actions = header_actions.child(
                button_base(
                    "live-manual-mcp-refresh",
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_live_manual_mcp_list(cx);
                })),
            );
        }
        header_actions = header_actions.child(
            button_base(
                "live-manual-mcp-close",
                t.tr("Close", "关闭"),
                Some("Cancel01Icon"),
                BtnVariant::Ghost,
                BtnSize::Xs,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_live_manual_mcp(cx);
            })),
        );

        panel = panel.child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(icon("PlugSocketIcon", 16., t.c("shell-ink")))
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(text_medium(heading))
                                .text_color(t.c("shell-strong"))
                                .child(heading),
                        ),
                )
                .child(header_actions),
        );

        // Input + direct paste & direct scan toolbar (zero redundant confirmation)
        let mut toolbar = col()
            .w_full()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(9.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"));

        if let Some(inp) = paste_input {
            let inp_submit = inp.clone();
            let has_text = !inp.read(cx).value().trim().is_empty();
            toolbar = toolbar.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(220.)).child(kettu_input(
                        inp,
                        Some("PlugSocketIcon"),
                        true,
                        32.,
                        t,
                    )))
                    .child(
                        button_base(
                            "live-manual-mcp-preview-input",
                            t.tr("Preview", "解析预览"),
                            Some("Search01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy || !has_text, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let text = inp_submit.read(cx).value().to_string();
                            this.submit_live_manual_mcp_text(text, cx);
                        })),
                    ),
            );
        }

        let inp_for_paste = paste_input.cloned();
        toolbar = toolbar
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "live-manual-mcp-paste",
                            t.tr("Paste from clipboard", "从剪贴板粘贴并预览"),
                            Some("Copy01Icon"),
                            if paste_input.is_some() {
                                BtnVariant::Secondary
                            } else {
                                BtnVariant::Primary
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(inp) = &inp_for_paste
                                && let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                            {
                                inp.update(cx, |s, cx| s.set_value(text.clone(), window, cx));
                                this.submit_live_manual_mcp_text(text, cx);
                                return;
                            }
                            this.preview_live_manual_mcp_from_clipboard(cx);
                        })),
                    )
                    .child(
                        button_base(
                            "live-manual-mcp-scan",
                            t.tr("Import from other tools", "从其他客户端扫描导入"),
                            Some("Search01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.discover_live_manual_mcp(cx);
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Supports HTTPS URLs, npx/uvx commands, or mcpServers JSON. Client scanning is read-only and never modifies existing tool files.",
                        "支持 HTTPS 网址、npx/uvx 命令或 mcpServers JSON；扫描其他客户端配置为只读操作，不会修改原有配置文件。",
                    )),
            );

        panel = panel.child(toolbar);

        // Busy status bar
        if let Some(kind) = state.pending_kind() {
            panel = panel.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(t.c("info-tint"))
                    .child(icon("RefreshIcon", 14., t.c("info")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("info"))
                            .child(busy_label(kind, t)),
                    ),
            );
        }

        // Local draft validation banner
        if let Some(problem) = state.draft_problem {
            panel = panel.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(8.))
                    .bg(t.c("settings-warn-bg"))
                    .child(icon("InformationCircleIcon", 15., t.c("settings-warn-ink")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.c("settings-warn-ink"))
                            .child(manual_mcp_draft_problem_label(problem, t)),
                    ),
            );
        }

        // Host error banner
        if let Some(code) = &state.error {
            panel = panel.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(180.))
                            .gap(px(8.))
                            .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(t.c("tone-red"))
                                    .child(manual_mcp_error_label(code, t)),
                            ),
                    ),
            );
        }

        // Upstream-aligned single-step removal confirmation (only for Remove; never for scan/add/toggle)
        if let Some(remove_card) = self.render_live_manual_mcp_remove_confirm(cx) {
            panel = panel.child(remove_card);
        }

        // Candidate preview/discovery review OR managed manual MCP list
        if let Some(source) = state.candidates_source {
            panel = panel.child(self.render_live_manual_mcp_candidates(source, cx));
        } else {
            panel = panel.child(self.render_live_manual_mcp_managed_list(cx));
        }

        panel
    }

    fn render_live_manual_mcp_remove_confirm(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();
        let (row_item, operation) = state.selected_managed()?;
        if operation != ManualMcpOperation::Remove {
            return None;
        }
        let title = if t.zh {
            format!("移除 MCP 服务器「{}」？", row_item.name)
        } else {
            format!("Remove MCP server \"{}\"?", row_item.name)
        };
        Some(
            col()
                .w_full()
                .p(px(14.))
                .gap(px(10.))
                .rounded(px(10.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("tone-red-edge"))
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon("Delete02Icon", 15., t.c("tone-red")))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(text_medium(&title))
                                .text_color(t.c("tone-red"))
                                .child(title),
                        ),
                )
                .child(render_target_block(&row_item.target, row_item.blocked, t))
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Removes this server from Kettu. Original configuration files in other tools remain untouched.",
                            "将从 Kettu 中移除该服务器，不会修改其他客户端的原有配置文件。",
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .justify_end()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            button_base(
                                "live-manual-mcp-manage-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_live_manual_mcp_confirm(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "live-manual-mcp-manage-confirm",
                                if busy {
                                    t.tr("Removing…", "移除中…")
                                } else {
                                    t.tr("Remove", "移除")
                                },
                                Some("Delete02Icon"),
                                BtnVariant::Danger,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_live_manual_mcp_manage(cx);
                            })),
                        ),
                ),
        )
    }

    fn render_live_manual_mcp_candidates(
        &self,
        source: ManualMcpCandidateSource,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();

        let title = match source {
            ManualMcpCandidateSource::Preview => t.tr("Preview configuration", "配置预览"),
            ManualMcpCandidateSource::Discovered => {
                t.tr("Discovered from other tools", "从其他客户端发现的 MCP")
            }
        };

        let mut section = col().w_full().gap(px(10.)).child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(text_medium(title))
                                .text_color(t.c("shell-ink"))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-faint"))
                                .child(state.candidates.len().to_string()),
                        ),
                )
                .child(
                    button_base(
                        "live-manual-mcp-discard-preview",
                        t.tr("Back", "返回列表"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.discard_live_manual_mcp_candidates(cx);
                    })),
                ),
        );

        if state.candidates_errors > 0 {
            let err_msg = if t.zh {
                format!(
                    "有 {} 处配置存在格式错误或不可读取，已跳过。",
                    state.candidates_errors
                )
            } else {
                format!(
                    "{} config file(s) could not be read or parsed and were skipped.",
                    state.candidates_errors
                )
            };
            section = section.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(11.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("settings-warn-bg"))
                    .child(icon("InformationCircleIcon", 14., t.c("settings-warn-ink")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(t.c("settings-warn-ink"))
                            .child(err_msg),
                    ),
            );
        }

        if state.candidates.is_empty() {
            let empty_title = match source {
                ManualMcpCandidateSource::Preview => t.tr(
                    "No MCP servers found in input",
                    "未在输入内容中解析到 MCP 服务器",
                ),
                ManualMcpCandidateSource::Discovered => t.tr(
                    "No MCP servers found in other tools",
                    "未在其他客户端配置中发现 MCP 服务器",
                ),
            };
            return section.child(
                col()
                    .w_full()
                    .items_center()
                    .py(px(22.))
                    .px(px(16.))
                    .gap(px(6.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(empty_title))
                            .text_color(t.c("shell-ink"))
                            .child(empty_title),
                    )
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_center()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Paste an HTTPS URL, an npx/uvx command, or a standard mcpServers JSON block to preview and add.",
                                "粘贴 HTTPS 网址、npx/uvx 命令或标准 mcpServers JSON 即可预览并直接添加。",
                            )),
                    ),
            );
        }

        let rows_list =
            col()
                .w_full()
                .gap(px(8.))
                .children(state.candidates.iter().enumerate().map(|(idx, item)| {
                    self.render_live_manual_mcp_candidate_row(idx, item, source, busy, cx)
                }));

        section.child(rows_list)
    }

    fn render_live_manual_mcp_candidate_row(
        &self,
        idx: usize,
        item: &ManualMcpRow,
        source: ManualMcpCandidateSource,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let actionable = item.is_actionable();
        let (tr_lbl, tr_tone) = manual_transport_pill(item.transport, t);

        let mut header_left = row()
            .flex_1()
            .min_w(px(180.))
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(text_medium(&item.name))
                    .text_color(if actionable {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .child(item.name.clone()),
            )
            .child(status_pill(t, tr_lbl, tr_tone));

        if item.secret_count > 0 {
            header_left = header_left.child(status_pill(
                t,
                secret_count_label(item.secret_count, true, t),
                PillTone::Warn,
            ));
        }

        if let Some(reason) = item.blocked {
            header_left = header_left.child(status_pill(
                t,
                manual_mcp_blocked_label(reason, t),
                match reason {
                    ManualMcpBlocked::Sensitive => PillTone::Bad,
                    _ => PillTone::Warn,
                },
            ));
        } else if !actionable {
            header_left = header_left.child(status_pill(
                t,
                t.tr("Preview expired", "预览已过期"),
                PillTone::Neutral,
            ));
        }

        let action_label = match source {
            ManualMcpCandidateSource::Preview => t.tr("Add & check", "添加并检查"),
            ManualMcpCandidateSource::Discovered => t.tr("Import", "导入"),
        };
        let handle_add = item.handle.clone();

        let mut body = col()
            .w_full()
            .gap(px(8.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(header_left)
                    .when(actionable, |el| {
                        el.child(
                            button_base(
                                SharedString::from(format!("live-manual-cand-add-{idx}")),
                                action_label,
                                Some("Tick02Icon"),
                                BtnVariant::Primary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.add_live_manual_mcp_candidate(handle_add.clone(), cx);
                                },
                            )),
                        )
                    }),
            )
            .child(render_target_block(&item.target, item.blocked, t));

        if let Some(reason) = item.blocked {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.5))
                    .text_color(t.c("shell-muted"))
                    .child(manual_mcp_blocked_detail(reason, t)),
            );
        }

        col()
            .w_full()
            .p(px(12.))
            .rounded(px(9.))
            .bg(if actionable {
                t.c("shell-card")
            } else {
                t.c("bg-subtle")
            })
            .border_1()
            .border_color(if actionable {
                t.c("border-default")
            } else {
                t.c("border-subtle")
            })
            .when(!actionable, |el| el.opacity(0.75))
            .child(body)
    }

    fn render_live_manual_mcp_managed_list(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();
        let hdr = t.tr("Managed manual MCP servers", "已添加的手动 MCP 服务器");

        let section = col().w_full().gap(px(10.)).child(
            row()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(text_medium(hdr))
                        .text_color(t.c("shell-ink"))
                        .child(hdr),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(state.manual_rows.len().to_string()),
                ),
        );

        if !state.manual_loaded && busy {
            return section;
        }

        if state.manual_rows.is_empty() {
            let empty_title = t.tr(
                "No manually added MCP servers yet",
                "尚未添加手动 MCP 服务器",
            );
            return section.child(
                col()
                    .w_full()
                    .items_center()
                    .py(px(22.))
                    .px(px(16.))
                    .gap(px(6.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(empty_title))
                            .text_color(t.c("shell-ink"))
                            .child(empty_title),
                    )
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_center()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Paste a configuration or import from other tools above to add a manual MCP server.",
                                "在上方粘贴配置或从其他客户端扫描即可添加手动 MCP 服务器。",
                            )),
                    ),
            );
        }

        let list =
            card_surface(t).overflow_hidden().children(
                state.manual_rows.iter().enumerate().map(|(idx, item)| {
                    self.render_live_manual_mcp_managed_row(idx, item, busy, cx)
                }),
            );

        section.child(list)
    }

    fn render_live_manual_mcp_managed_row(
        &self,
        idx: usize,
        item: &ManualMcpRow,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let actionable = item.is_actionable();
        let (tr_lbl, tr_tone) = manual_transport_pill(item.transport, t);
        let (state_lbl, state_tone) = if item.on {
            (t.tr("Enabled", "已启用"), PillTone::Ok)
        } else {
            (t.tr("Disabled", "已停用"), PillTone::Neutral)
        };

        let server_id = self.resolve_manual_mcp_server_id(item);
        let status = server_id.as_deref().and_then(|sid| {
            self.live_market
                .overview
                .as_ref()
                .and_then(|o| o.mcp.servers.iter().find(|s| s.server_id == sid))
        });
        let oauth_state = server_id
            .as_deref()
            .and_then(|sid| self.live_market.mcp_oauth_for(sid));
        let oauth_busy = server_id
            .as_deref()
            .is_some_and(|sid| self.live_market.is_mcp_oauth_busy(sid));
        let needs_sign_in = item.on
            && (status.is_some_and(|s| {
                s.run_state == "needs-sign-in"
                    || s.check_state.as_deref() == Some("needs-sign-in")
                    || matches!(
                        s.connection_state.as_deref(),
                        Some("needs-reconnect" | "disconnected")
                    )
            }) || oauth_state.is_some());

        let mut header_left = row()
            .flex_1()
            .min_w(px(180.))
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(if item.on {
                        text_medium(&item.name)
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if item.on {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .child(item.name.clone()),
            )
            .child(status_pill(t, state_lbl, state_tone))
            .child(status_pill(t, tr_lbl, tr_tone));

        if let Some(st) = status {
            if st.connection_state.as_deref() == Some("connected") {
                header_left =
                    header_left.child(status_pill(t, t.tr("Signed in", "已登录"), PillTone::Ok));
            } else if needs_sign_in {
                header_left = header_left.child(status_pill(
                    t,
                    t.tr("Needs sign-in", "需要登录"),
                    PillTone::Warn,
                ));
            }
        }

        if item.secret_count > 0 {
            header_left = header_left.child(status_pill(
                t,
                secret_count_label(item.secret_count, false, t),
                PillTone::Neutral,
            ));
        }
        if let Some(reason) = item.blocked {
            header_left = header_left.child(status_pill(
                t,
                manual_mcp_blocked_label(reason, t),
                PillTone::Warn,
            ));
        }

        let mut actions = row().flex_none().flex_wrap().items_center().gap(px(8.));

        // Direct OAuth sign-in action when server supports/requires OAuth
        if let Some(sid) = server_id.clone()
            && item.transport == ManualMcpTransport::Http
            && needs_sign_in
        {
            let sid_oauth = sid.clone();
            actions = actions.child(
                button_base(
                    SharedString::from(format!("live-manual-oauth-{idx}")),
                    if oauth_busy {
                        t.tr("Signing in…", "登录中…")
                    } else {
                        t.tr("Sign in", "登录")
                    },
                    Some("Key01Icon"),
                    BtnVariant::Primary,
                    BtnSize::Xs,
                    t,
                )
                .when(oauth_busy, |el| el.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_live_mcp_oauth_connect(sid_oauth.clone(), cx);
                })),
            );
        }

        // Direct link to full server configuration, endpoint/header editor & tools
        if let Some(sid) = server_id {
            actions = actions.child(
                button_base(
                    SharedString::from(format!("live-manual-edit-{idx}")),
                    t.tr("Edit & settings", "编辑与设置"),
                    Some("Settings01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_live_manual_mcp(cx);
                    this.open_market_servers(sid.clone(), window, cx);
                })),
            );
        }

        if actionable {
            let toggle_handle = item.handle.clone();
            let next_on = !item.on;
            let remove_handle = item.handle.clone();
            actions = actions
                .child(
                    toggle_switch(
                        SharedString::from(format!("live-manual-toggle-{idx}")),
                        item.on,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_live_manual_mcp_enabled(toggle_handle.clone(), next_on, cx);
                    })),
                )
                .child(
                    button_base(
                        SharedString::from(format!("live-manual-remove-{idx}")),
                        t.tr("Remove", "移除"),
                        Some("Delete02Icon"),
                        BtnVariant::Danger,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_live_manual_mcp_manage_confirm(
                            remove_handle.clone(),
                            ManualMcpOperation::Remove,
                            cx,
                        );
                    })),
                );
        } else {
            actions = actions.child(
                button_base(
                    SharedString::from(format!("live-manual-stale-refresh-{idx}")),
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .when(busy, |el| el.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_live_manual_mcp_list(cx);
                })),
            );
        }

        col()
            .w_full()
            .p(px(14.))
            .gap(px(8.))
            .when(idx > 0, |el| {
                el.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(header_left)
                    .child(actions),
            )
            .child(render_target_block(&item.target, item.blocked, t))
    }
}
