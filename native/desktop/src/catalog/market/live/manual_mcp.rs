//! Local-only Manual MCP import & management UI rendered inside Live Marketplace.
//! Matches existing GPUI marketplace widgets, light/dark semantic tokens, and bilingual copy.

use gpui::prelude::*;
use gpui::{Div, FontWeight, SharedString, div, px};

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, float_shadow, status_pill,
    text_medium,
};
use crate::market_live::{
    ManualMcpBlocked, ManualMcpCandidateSource, ManualMcpConfirm, ManualMcpOperation,
    ManualMcpRequestKind, ManualMcpRow, ManualMcpTransport, manual_mcp_blocked_detail,
    manual_mcp_blocked_label, manual_mcp_draft_problem_label, manual_mcp_error_label,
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
        ManualMcpRequestKind::List => t.tr(
            "Loading manual MCP servers from local host…",
            "正在从本机宿主读取手动 MCP 列表…",
        ),
        ManualMcpRequestKind::Preview => t.tr(
            "Inspecting pasted configuration on local host…",
            "正在由本机宿主安全解析剪贴板配置…",
        ),
        ManualMcpRequestKind::Discover => t.tr(
            "Scanning known local client MCP configurations…",
            "正在只读扫描本机已知客户端 MCP 配置…",
        ),
        ManualMcpRequestKind::Add => t.tr(
            "Adding confirmed MCP server on local host…",
            "正在写入已确认的手动 MCP 服务器…",
        ),
        ManualMcpRequestKind::Manage(ManualMcpOperation::Enable) => {
            t.tr("Enabling manual MCP server…", "正在启用手动 MCP 服务器…")
        }
        ManualMcpRequestKind::Manage(ManualMcpOperation::Disable) => {
            t.tr("Disabling manual MCP server…", "正在停用手动 MCP 服务器…")
        }
        ManualMcpRequestKind::Manage(ManualMcpOperation::Remove) => {
            t.tr("Removing manual MCP server…", "正在移除手动 MCP 服务器…")
        }
    }
}

impl Workbench {
    pub(super) fn render_live_manual_mcp_entry_slot(
        &self,
        id: &'static str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open = self.live_market.manual_mcp.open;
        let title = t.tr(
            "Manual MCP servers (paste or scan local clients)",
            "手动添加与管理 MCP（粘贴配置或扫描本机客户端）",
        );
        let subtitle = t.tr(
            "Read-only preview before adding. Supports safe HTTPS endpoints and standard npx/uvx commands for all agents.",
            "先安全预览再二次确认添加；支持安全 HTTPS 接口与常用 npx/uvx 命令，对全部智能体生效。",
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
                                        row()
                                            .flex_wrap()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .font_weight(text_medium(title))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(title),
                                            )
                                            .child(status_pill(
                                                t,
                                                t.tr("Local only", "仅本机"),
                                                PillTone::Neutral,
                                            )),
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

    pub(super) fn render_live_manual_mcp_panel(&self, cx: &mut gpui::Context<Self>) -> Div {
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
                        )
                        .child(status_pill(
                            t,
                            t.tr("Local host · All agents", "仅本机 · 全部智能体"),
                            PillTone::Neutral,
                        )),
                )
                .child(header_actions),
        );

        // One-shot clipboard paste & explicit scan toolbar
        panel = panel.child(
            col()
                .w_full()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            button_base(
                                "live-manual-mcp-paste",
                                t.tr("Paste config from clipboard & preview", "从剪贴板粘贴配置并预览"),
                                Some("Copy01Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.preview_live_manual_mcp_from_clipboard(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "live-manual-mcp-scan",
                                t.tr("Scan local client configs…", "扫描本机客户端配置…"),
                                Some("Search01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stage_live_manual_mcp_discover_confirm(cx);
                            })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Reads your system clipboard once only when clicked; raw config text is immediately discarded and never displayed or logged. Supports safe HTTPS URLs and standard npx/uvx commands (single selection, enabled for all agents).",
                            "仅在点击粘贴时读取一次系统剪贴板送交本机宿主安全预检，原始明文草稿立即丢弃，绝不显示或写入日志/历史。支持安全 HTTPS 接口与常用 npx/uvx 命令（单条确认、对全部智能体生效）。",
                        )),
                ),
        );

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

        // Local clipboard/draft problem banner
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

        // Host error banner (fixed safe codes only)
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

        // Explicit confirmation card (Discover / Add / Enable / Disable / Remove)
        if let Some(confirm_card) = self.render_live_manual_mcp_confirm_card(cx) {
            panel = panel.child(confirm_card);
        }

        // Candidate preview/discovery review OR managed manual MCP list
        if let Some(source) = state.candidates_source {
            panel = panel.child(self.render_live_manual_mcp_candidates(source, cx));
        } else {
            panel = panel.child(self.render_live_manual_mcp_managed_list(cx));
        }

        panel
    }

    fn render_live_manual_mcp_confirm_card(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();

        match state.confirm.as_ref()? {
            ManualMcpConfirm::Discover => {
                let title = t.tr(
                    "Scan known local client MCP configs?",
                    "确认扫描本机已知客户端 MCP 配置？",
                );
                Some(
                    col()
                        .w_full()
                        .p(px(14.))
                        .gap(px(10.))
                        .rounded(px(10.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(icon("Shield01Icon", 15., t.c("shell-strong")))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(text_medium(title))
                                        .text_color(t.c("shell-strong"))
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(18.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Performs a read-only scan of known local AI client MCP config files on this computer and shows a safe preview. Nothing is added, started, or connected until you select one entry and confirm. Original client files are never modified.",
                                    "将只读扫描本机已知 AI 客户端的 MCP 配置文件并展示安全预览。在你单选一条并完成二次确认前，不会添加、执行任何命令或发起联网检查，也不会修改原配置文件。",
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
                                        "live-manual-mcp-disc-cancel",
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
                                        "live-manual-mcp-disc-confirm",
                                        if busy {
                                            t.tr("Scanning…", "扫描中…")
                                        } else {
                                            t.tr("Confirm scan", "确认扫描")
                                        },
                                        Some("Search01Icon"),
                                        BtnVariant::Primary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_live_manual_mcp_discover(cx);
                                    })),
                                ),
                        ),
                )
            }
            ManualMcpConfirm::Add { .. } => {
                let row_item = state.selected_candidate()?;
                let (tr_lbl, tr_tone) = manual_transport_pill(row_item.transport, t);
                let title = if t.zh {
                    format!("确认添加 MCP 服务器「{}」？", row_item.name)
                } else {
                    format!("Confirm adding MCP server \"{}\"?", row_item.name)
                };
                let mut card = col()
                    .w_full()
                    .p(px(14.))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("focus"))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(icon("Shield01Icon", 15., t.c("shell-strong")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&title))
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .child(status_pill(t, tr_lbl, tr_tone))
                            .child(status_pill(
                                t,
                                if row_item.secret_count > 0 {
                                    secret_count_label(row_item.secret_count, true, t)
                                } else {
                                    t.tr("0 secrets", "不含密钥").to_owned()
                                },
                                if row_item.secret_count > 0 {
                                    PillTone::Warn
                                } else {
                                    PillTone::Neutral
                                },
                            )),
                    )
                    .child(
                        col()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child(match row_item.transport {
                                        ManualMcpTransport::Http => {
                                            t.tr("Complete remote endpoint", "完整远端运行目标")
                                        }
                                        ManualMcpTransport::Stdio => {
                                            t.tr("Complete local command & arguments", "完整本机命令与参数")
                                        }
                                    }),
                            )
                            .child(render_target_block(&row_item.target, row_item.blocked, t)),
                    )
                    .child(
                        row()
                            .w_full()
                            .items_start()
                            .gap(px(8.))
                            .px(px(11.))
                            .py(px(9.))
                            .rounded(px(8.))
                            .bg(t.c("settings-warn-bg"))
                            .child(icon("InformationCircleIcon", 15., t.c("settings-warn-ink")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(t.c("settings-warn-ink"))
                                    .child(t.tr(
                                        "Warning: Adding enables this MCP server for all agents. The local AgentHost may automatically start this local program or connect to the remote endpoint to check tools. Confirm only if you trust this target.",
                                        "安全警告：确认添加后将对全部智能体生效；现有 AgentHost 可能会自动启动该本机程序或联网连接远端地址进行检查。请确认完全信任上方运行目标后再继续。",
                                    )),
                            ),
                    );

                if row_item.secret_count > 0 {
                    card = card.child(
                        row()
                            .gap(px(6.))
                            .child(icon("SquareLock02Icon", 13., t.c("shell-muted")))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(if t.zh {
                                        format!(
                                            "配置中包含 {} 项密钥，将在添加时写入本机宿主钥匙串，不会在界面明文展示。",
                                            row_item.secret_count
                                        )
                                    } else {
                                        format!(
                                            "{} secret value(s) will be stored in the local host keychain on add and never displayed here.",
                                            row_item.secret_count
                                        )
                                    }),
                            ),
                    );
                }

                Some(
                    card.child(
                        row()
                            .w_full()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "live-manual-mcp-add-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.cancel_live_manual_mcp_confirm(cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "live-manual-mcp-add-confirm",
                                    if busy {
                                        t.tr("Adding…", "添加中…")
                                    } else {
                                        t.tr("Confirm add", "确认添加")
                                    },
                                    Some("Tick02Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm_live_manual_mcp_add(cx);
                                    },
                                )),
                            ),
                    ),
                )
            }
            ManualMcpConfirm::Manage { .. } => {
                let (row_item, operation) = state.selected_managed()?;
                let is_remove = operation == ManualMcpOperation::Remove;
                let (title, body, confirm_lbl, confirm_icon, confirm_variant) = match operation {
                    ManualMcpOperation::Enable => (
                        if t.zh {
                            format!("确认启用手动 MCP「{}」？", row_item.name)
                        } else {
                            format!("Enable manual MCP server \"{}\"?", row_item.name)
                        },
                        t.tr(
                            "Enabling activates this server for all agents. The local AgentHost may start the command or connect to the remote endpoint.",
                            "启用后将对全部智能体生效，本机 AgentHost 可能会启动该命令或连接远端地址。",
                        ),
                        if busy {
                            t.tr("Enabling…", "启用中…")
                        } else {
                            t.tr("Confirm enable", "确认启用")
                        },
                        Some("Tick02Icon"),
                        BtnVariant::Primary,
                    ),
                    ManualMcpOperation::Disable => (
                        if t.zh {
                            format!("确认停用手动 MCP「{}」？", row_item.name)
                        } else {
                            format!("Disable manual MCP server \"{}\"?", row_item.name)
                        },
                        t.tr(
                            "Disabling stops offering this MCP server to agents while keeping its manual configuration record in Kettu.",
                            "停用后将不再向智能体提供该 MCP 服务器，其手动配置记录仍会保留在 Kettu 中。",
                        ),
                        if busy {
                            t.tr("Disabling…", "停用中…")
                        } else {
                            t.tr("Confirm disable", "确认停用")
                        },
                        None,
                        BtnVariant::SolidInk,
                    ),
                    ManualMcpOperation::Remove => (
                        if t.zh {
                            format!("确认移除手动 MCP「{}」？", row_item.name)
                        } else {
                            format!("Remove manual MCP server \"{}\"?", row_item.name)
                        },
                        t.tr(
                            "Removing deletes this manual MCP server from Kettu. Any original configuration files in external clients remain untouched.",
                            "移除将从 Kettu 删除此手动 MCP 记录，不会反向修改外部客户端的原配置文件。",
                        ),
                        if busy {
                            t.tr("Removing…", "移除中…")
                        } else {
                            t.tr("Confirm remove", "确认移除")
                        },
                        Some("Delete02Icon"),
                        BtnVariant::Danger,
                    ),
                };

                Some(
                    col()
                        .w_full()
                        .p(px(14.))
                        .gap(px(10.))
                        .rounded(px(10.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(if is_remove {
                            t.c("tone-red-edge")
                        } else {
                            t.c("border-default")
                        })
                        .child(
                            row()
                                .gap(px(8.))
                                .child(icon(
                                    "Shield01Icon",
                                    15.,
                                    if is_remove {
                                        t.c("tone-red")
                                    } else {
                                        t.c("shell-strong")
                                    },
                                ))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(text_medium(&title))
                                        .text_color(if is_remove {
                                            t.c("tone-red")
                                        } else {
                                            t.c("shell-strong")
                                        })
                                        .child(title),
                                ),
                        )
                        .child(render_target_block(&row_item.target, row_item.blocked, t))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(18.5))
                                .text_color(t.c("shell-muted"))
                                .child(body),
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
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.cancel_live_manual_mcp_confirm(cx);
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "live-manual-mcp-manage-confirm",
                                        confirm_lbl,
                                        confirm_icon,
                                        confirm_variant,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.confirm_live_manual_mcp_manage(cx);
                                        },
                                    )),
                                ),
                        ),
                )
            }
        }
    }

    fn render_live_manual_mcp_candidates(
        &self,
        source: ManualMcpCandidateSource,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();
        let selected_handle = match state.confirm.as_ref() {
            Some(ManualMcpConfirm::Add { handle }) => Some(handle.as_str()),
            _ => None,
        };

        let title = match source {
            ManualMcpCandidateSource::Preview => t.tr("Preview from clipboard", "粘贴配置安全预览"),
            ManualMcpCandidateSource::Discovered => {
                t.tr("Discovered from local clients", "本机客户端只读扫描结果")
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
                        t.tr("Discard & back", "丢弃预览并返回"),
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
                    "有 {} 处配置或条目存在格式错误或不可读取，已安全跳过。",
                    state.candidates_errors
                )
            } else {
                format!(
                    "{} config file(s) or entries could not be parsed safely and were skipped.",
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
                    "No addable MCP servers found in pasted text",
                    "粘贴内容中未解析到可添加的 MCP 服务器",
                ),
                ManualMcpCandidateSource::Discovered => t.tr(
                    "No MCP servers found in known local client configs",
                    "未在已知本机客户端配置中发现 MCP 服务器",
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
                                "Copy a safe HTTPS URL, an npx/uvx command, or a standard mcpServers JSON block and click paste again.",
                                "请复制安全 HTTPS 网址、常用 npx/uvx 命令或标准 mcpServers JSON 后重新点击粘贴预览。",
                            )),
                    ),
            );
        }

        let hint = t.tr(
            "Select one safe server below to review the full warning and confirm adding it. Blocked items cannot be selected.",
            "点击下方任意一条安全候选进行二次确认添加；已阻断条目不可点击。",
        );
        section = section.child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-muted"))
                .child(hint),
        );

        let rows_list =
            col()
                .w_full()
                .gap(px(8.))
                .children(state.candidates.iter().enumerate().map(|(idx, item)| {
                    let selected = selected_handle.is_some_and(|h| h == item.handle);
                    self.render_live_manual_mcp_candidate_row(idx, item, selected, busy, cx)
                }));

        section.child(rows_list)
    }

    fn render_live_manual_mcp_candidate_row(
        &self,
        idx: usize,
        item: &ManualMcpRow,
        selected: bool,
        busy: bool,
        cx: &mut gpui::Context<Self>,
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
                        el.child(status_pill(
                            t,
                            if selected {
                                t.tr("Selected", "已选中")
                            } else {
                                t.tr("Select to add…", "点选以确认添加…")
                            },
                            if selected {
                                PillTone::Accent
                            } else {
                                PillTone::Neutral
                            },
                        ))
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

        if !actionable {
            return col()
                .w_full()
                .p(px(12.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .opacity(0.75)
                .child(body);
        }

        let handle_click = item.handle.clone();
        div().w_full().child(
            col()
                .id(SharedString::from(format!("live-manual-cand-{idx}")))
                .role(gpui::Role::Button)
                .aria_label(item.name.clone())
                .w_full()
                .p(px(12.))
                .rounded(px(9.))
                .bg(if selected {
                    t.c("bg-hover")
                } else {
                    t.c("shell-card")
                })
                .border_1()
                .border_color(if selected {
                    t.c("focus")
                } else {
                    t.c("border-default")
                })
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .when(busy, |el| el.opacity(0.6))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_live_manual_mcp_candidate(handle_click.clone(), cx);
                }))
                .child(body),
        )
    }

    fn render_live_manual_mcp_managed_list(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_market.manual_mcp;
        let busy = state.is_busy();
        let hdr = t.tr("Managed manual MCP servers", "已保存的手动 MCP 服务器");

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
                                "Paste a config from your clipboard or scan known local client configs above to preview before adding.",
                                "可点击上方从剪贴板粘贴配置，或扫描本机已知客户端配置进行安全预览后再添加。",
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
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let actionable = item.is_actionable();
        let (tr_lbl, tr_tone) = manual_transport_pill(item.transport, t);
        let (state_lbl, state_tone) = if item.on {
            (t.tr("Enabled", "已启用"), PillTone::Ok)
        } else {
            (t.tr("Disabled", "已停用"), PillTone::Neutral)
        };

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

        let actions = if actionable {
            let toggle_handle = item.handle.clone();
            let toggle_op = if item.on {
                ManualMcpOperation::Disable
            } else {
                ManualMcpOperation::Enable
            };
            let remove_handle = item.handle.clone();
            row()
                .flex_none()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    button_base(
                        SharedString::from(format!("live-manual-toggle-{idx}")),
                        if item.on {
                            t.tr("Disable…", "停用…")
                        } else {
                            t.tr("Enable…", "启用…")
                        },
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stage_live_manual_mcp_manage_confirm(
                            toggle_handle.clone(),
                            toggle_op,
                            cx,
                        );
                    })),
                )
                .child(
                    button_base(
                        SharedString::from(format!("live-manual-remove-{idx}")),
                        t.tr("Remove…", "移除…"),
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
                )
        } else {
            row().flex_none().child(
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
            )
        };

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
