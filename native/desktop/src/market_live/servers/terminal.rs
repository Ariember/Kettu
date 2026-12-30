//! Terminal & External Apps MCP takeover UI (`market.mcpTerminal*` via `servers.terminal*`).
//! Aligns with upstream `mcp-terminal.tsx`: target rows, Turn-On confirmation plan with
//! masked file diffs, Turn-Off confirmation plan, Drift resolution, and Backups restore.

use gpui::prelude::*;
use gpui::{Context, Div, div, px};
use serde_json::{Map, Value, json};

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, status_pill, text_medium,
    toggle_switch,
};
use crate::market_live::market_error_label;
use crate::ui::{col, icon, row};

use super::model::{PendingKind, TerminalModal};
use super::render::{format_utc_hm, section_heading};

impl Workbench {
    pub(super) fn render_servers_terminal_panel(
        &self,
        _narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_market.servers;
        let busy = state.is_mutating();
        let loading = state.is_loading();

        let mut wrap = col().w_full().gap(px(14.)).child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    col()
                        .gap(px(2.))
                        .child(section_heading(
                            t.tr("Terminal & external apps", "终端与外部应用接入"),
                            t,
                        ))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Share Oinas's MCP servers with CLI agents and desktop apps via Oinas's bridge, with automatic encrypted backups before writing.",
                                    "通过 Oinas 桥接向本机命令行智能体与其他桌面应用同步 MCP 服务器；修改任何配置前都会先预览差异并自动备份。",
                                )),
                        ),
                )
                .child(
                    button_base(
                        "srv-term-refresh",
                        if loading { t.tr("Refreshing…", "刷新中…") } else { t.tr("Refresh", "刷新") },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(loading || busy, |b| b.opacity(0.5).cursor_default().tab_stop(false))
                    .when(!loading && !busy, |b| b.on_click(cx.listener(|this, _, _, cx| {
                        this.request_server_terminal_list(cx);
                        cx.notify();
                    }))),
                ),
        );

        if let Some(err) = state.terminal_error.as_ref() {
            wrap = wrap.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("AlertCircleIcon", 15., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(t.c("tone-red"))
                            .child(market_error_label(err, t)),
                    ),
            );
        }

        if let Some(modal) = state.terminal_modal.as_ref() {
            wrap = wrap.child(self.render_terminal_modal(modal, busy, cx));
        }

        if !state.terminal_loaded {
            return wrap.child(
                card_surface(t).p(px(16.)).child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Reading terminal MCP status…", "正在读取终端接入状态…")),
                ),
            );
        }

        if state.terminal_rows.is_empty() {
            return wrap.child(
                card_surface(t).p(px(16.)).child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                        "No supported terminal agents or external apps detected on this computer.",
                        "当前电脑未检测到支持的终端智能体或外部应用。",
                    )),
                ),
            );
        }

        let mut list = card_surface(t).overflow_hidden();
        for (idx, item) in state.terminal_rows.iter().enumerate() {
            let target_sw = item.target.clone();
            let target_drift = item.target.clone();
            let target_bkp = item.target.clone();
            let is_on = item.on;
            let disabled = item.unsupported.is_some() || (item.error.is_some() && !item.on);

            let fact_line = if let Some(err) = item.error.as_deref() {
                format!("{err} · {}", item.file_label)
            } else if let Some(unsup) = item.unsupported.as_deref() {
                format!("{unsup} · {}", item.file_label)
            } else {
                let mut parts = vec![if item.changed > 0 {
                    if t.zh {
                        format!("{} 项外部变更", item.changed)
                    } else {
                        format!("{} external change(s)", item.changed)
                    }
                } else if item.on {
                    t.tr("Using Oinas MCP", "已接入 Oinas MCP").to_owned()
                } else if t.zh {
                    format!("自有 {} 项服务", item.own)
                } else {
                    format!("{} own server(s)", item.own)
                }];
                if !item.file_label.is_empty() {
                    parts.push(item.file_label.clone());
                }
                if !item.shared_labels.is_empty() {
                    parts.push(item.shared_labels.join(", "));
                }
                if let Some(ts) = item.backed_up_at {
                    parts.push(format!(
                        "{} {}",
                        t.tr("Backup", "已备份"),
                        format_utc_hm(ts)
                    ));
                }
                parts.join(" · ")
            };

            list = list.child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(12.))
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(200.))
                            .gap(px(10.))
                            .child(icon(
                                if item.is_app {
                                    "ComputerIcon"
                                } else {
                                    "CommandLineIcon"
                                },
                                16.,
                                t.c("shell-ink"),
                            ))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        row()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(text_medium(&item.label))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(item.label.clone()),
                                            )
                                            .when(item.on, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Active", "已开启"),
                                                    PillTone::Ok,
                                                ))
                                            })
                                            .when(item.changed > 0, |el| {
                                                el.child(status_pill(
                                                    t,
                                                    t.tr("Changed", "有变更"),
                                                    PillTone::Warn,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(fact_line),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .when(item.changed > 0 && item.on, |el| {
                                el.child(
                                    button_base(
                                        ("srv-term-drift", idx),
                                        t.tr("Review", "处理差异"),
                                        Some("Shield01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.send_servers_action(
                                                json!({
                                                    "action": "servers.terminalDrift",
                                                    "target": target_drift,
                                                }),
                                                PendingKind::TerminalDrift,
                                                cx,
                                            );
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .when(item.backed_up_at.is_some(), |el| {
                                el.child(
                                    button_base(
                                        ("srv-term-backups", idx),
                                        t.tr("Backups", "备份"),
                                        Some("File01Icon"),
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.send_servers_action(
                                                json!({
                                                    "action": "servers.terminalBackups",
                                                    "target": target_bkp,
                                                }),
                                                PendingKind::TerminalBackups,
                                                cx,
                                            );
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .child(
                                toggle_switch(("srv-term-sw", idx), is_on, t)
                                    .when(disabled || busy, |el| el.opacity(0.45))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if disabled || this.live_market.servers.is_mutating() {
                                            return;
                                        }
                                        if is_on {
                                            this.send_servers_action(
                                                json!({
                                                    "action": "servers.terminalOffPlan",
                                                    "target": target_sw,
                                                }),
                                                PendingKind::TerminalOffPlan,
                                                cx,
                                            );
                                        } else {
                                            this.send_servers_action(
                                                json!({
                                                    "action": "servers.terminalPlan",
                                                    "target": target_sw,
                                                }),
                                                PendingKind::TerminalPlan,
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        wrap.child(list)
    }

    fn render_terminal_modal(
        &self,
        modal: &TerminalModal,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        match modal {
            TerminalModal::TurnOn { plan, show_diff } => {
                let target = plan.target.clone();
                let plan_handle = plan.plan_handle.clone();
                let mut card = card_surface(t)
                    .p(px(16.))
                    .gap(px(10.))
                    .border_color(t.c("focus"))
                    .child(section_heading(
                        if t.zh {
                            format!("确认开启终端接入 · {}", plan.target)
                        } else {
                            format!("Confirm terminal takeover · {}", plan.target)
                        },
                        t,
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(if t.zh {
                                format!(
                                    "将修改 {} 个配置文件（写入前自动加密备份），导入 {} 项已有服务，写入 {} 项 Oinas MCP 桥接。",
                                    plan.files.len(),
                                    plan.imports.len(),
                                    plan.entries.len()
                                )
                            } else {
                                format!(
                                    "Updates {} config file(s) (backed up first), imports {} existing server(s), and adds {} Oinas MCP bridge entry(ies).",
                                    plan.files.len(),
                                    plan.imports.len(),
                                    plan.entries.len()
                                )
                            }),
                    );

                if !plan.entries.is_empty() {
                    let names: Vec<String> = plan
                        .entries
                        .iter()
                        .map(|e| {
                            if e.replaces {
                                format!("{} ({})", e.name, t.tr("replaces", "替换"))
                            } else {
                                e.name.clone()
                            }
                        })
                        .collect();
                    card = card.child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .text_color(t.c("shell-ink"))
                            .child(names.join(", ")),
                    );
                }

                card = card.child(
                    row().child(
                        button_base(
                            "srv-term-toggle-diff",
                            if *show_diff {
                                t.tr("Hide exact changes", "隐藏精确变更")
                            } else {
                                t.tr("Show exact changes", "查看精确配置差异")
                            },
                            Some("ArrowDown01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(TerminalModal::TurnOn { show_diff, .. }) =
                                this.live_market.servers.terminal_modal.as_mut()
                            {
                                *show_diff = !*show_diff;
                                cx.notify();
                            }
                        })),
                    ),
                );

                if *show_diff {
                    for file in &plan.files {
                        card = card.child(
                            col()
                                .gap(px(4.))
                                .p(px(10.))
                                .rounded(px(7.))
                                .bg(t.c("bg-code-block"))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-strong"))
                                        .child(format!(
                                            "{} ({})",
                                            file.file_label,
                                            file.keys.join(", ")
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-muted"))
                                        .child(file.after.clone()),
                                ),
                        );
                    }
                }

                card.child(
                    row()
                        .w_full()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button_base(
                                "srv-term-on-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.servers.terminal_modal = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "srv-term-on-confirm",
                                if busy {
                                    t.tr("Applying…", "应用中…")
                                } else {
                                    t.tr("Turn on", "确认开启")
                                },
                                Some("Tick02Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.send_servers_action(
                                        json!({
                                            "action": "servers.terminalOn",
                                            "target": target,
                                            "planHandle": plan_handle,
                                            "confirm": true,
                                        }),
                                        PendingKind::TerminalOn,
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                        ),
                )
            }
            TerminalModal::TurnOff(plan) => {
                let target = plan.target.clone();
                card_surface(t)
                    .p(px(16.))
                    .gap(px(10.))
                    .border_color(t.c("border-default"))
                    .child(section_heading(
                        if t.zh {
                            format!("确认关闭终端接入 · {}", plan.target)
                        } else {
                            format!("Turn off terminal takeover · {}", plan.target)
                        },
                        t,
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(if t.zh {
                                format!(
                                    "将恢复 {} 项原有服务，并移除 {} 项 Oinas 写入的桥接条目。",
                                    plan.back.len(),
                                    plan.removed.len()
                                )
                            } else {
                                format!(
                                    "Restores {} original entry(ies) and removes {} Oinas bridge entry(ies).",
                                    plan.back.len(),
                                    plan.removed.len()
                                )
                            }),
                    )
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "srv-term-off-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_market.servers.terminal_modal = None;
                                    cx.notify();
                                })),
                            )
                            .child(
                                button_base(
                                    "srv-term-off-confirm",
                                    if busy {
                                        t.tr("Turning off…", "关闭中…")
                                    } else {
                                        t.tr("Turn off", "确认关闭")
                                    },
                                    None,
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_servers_action(
                                        json!({
                                            "action": "servers.terminalOff",
                                            "target": target,
                                            "confirm": true,
                                        }),
                                        PendingKind::TerminalOff,
                                        cx,
                                    );
                                    cx.notify();
                                })),
                            ),
                    )
            }
            TerminalModal::Drift {
                target,
                rows,
                choices,
            } => {
                let target_apply = target.clone();
                let mut card = card_surface(t)
                    .p(px(16.))
                    .gap(px(10.))
                    .border_color(t.c("tone-amber-edge"))
                    .child(section_heading(
                        if t.zh {
                            format!("处理外部配置变更 · {target}")
                        } else {
                            format!("Resolve external config changes · {target}")
                        },
                        t,
                    ));

                for (idx, item) in rows.iter().enumerate() {
                    let keep_file = choices
                        .iter()
                        .find(|(n, _)| n == &item.name)
                        .map(|(_, v)| *v)
                        .unwrap_or(true);
                    let name_f = item.name.clone();
                    let name_k = item.name.clone();
                    card = card.child(
                        row()
                            .w_full()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .p(px(10.))
                            .rounded(px(7.))
                            .bg(t.c("bg-subtle"))
                            .child(
                                col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(item.name.clone()),
                                    )
                                    .when_some(item.command.as_ref(), |el, cmd| {
                                        el.child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.))
                                                .text_color(t.c("shell-muted"))
                                                .child(cmd.clone()),
                                        )
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(
                                        button_base(
                                            ("srv-drift-file", idx),
                                            t.tr("Keep file", "保留文件"),
                                            None,
                                            if keep_file {
                                                BtnVariant::SolidInk
                                            } else {
                                                BtnVariant::Secondary
                                            },
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(TerminalModal::Drift {
                                                    choices, ..
                                                }) =
                                                    this.live_market.servers.terminal_modal.as_mut()
                                                    && let Some((_, v)) = choices
                                                        .iter_mut()
                                                        .find(|(n, _)| n == &name_f)
                                                {
                                                    *v = true;
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                    .child(
                                        button_base(
                                            ("srv-drift-kettu", idx),
                                            t.tr("Restore Oinas", "恢复 Oinas"),
                                            None,
                                            if !keep_file {
                                                BtnVariant::SolidInk
                                            } else {
                                                BtnVariant::Secondary
                                            },
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(TerminalModal::Drift {
                                                    choices, ..
                                                }) =
                                                    this.live_market.servers.terminal_modal.as_mut()
                                                    && let Some((_, v)) = choices
                                                        .iter_mut()
                                                        .find(|(n, _)| n == &name_k)
                                                {
                                                    *v = false;
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    ),
                            ),
                    );
                }

                card.child(
                    row()
                        .w_full()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button_base(
                                "srv-drift-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.servers.terminal_modal = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "srv-drift-apply",
                                t.tr("Apply choices", "应用选择"),
                                Some("Tick02Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let mut map = Map::new();
                                    if let Some(TerminalModal::Drift { choices, .. }) =
                                        this.live_market.servers.terminal_modal.as_ref()
                                    {
                                        for (name, keep_file) in choices {
                                            map.insert(
                                                name.clone(),
                                                Value::String(if *keep_file {
                                                    "file".to_owned()
                                                } else {
                                                    "kettu".to_owned()
                                                }),
                                            );
                                        }
                                    }
                                    this.send_servers_action(
                                        json!({
                                            "action": "servers.terminalResolve",
                                            "target": target_apply,
                                            "choices": map,
                                            "confirm": true,
                                        }),
                                        PendingKind::TerminalResolve,
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                        ),
                )
            }
            TerminalModal::Backups { target, rows } => {
                let mut card = card_surface(t)
                    .p(px(16.))
                    .gap(px(10.))
                    .child(section_heading(
                        if t.zh {
                            format!("配置备份记录 · {target}")
                        } else {
                            format!("Config backups · {target}")
                        },
                        t,
                    ))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Restoring replaces the target config file with the chosen backup. Restoring the original pre-takeover backup also turns takeover off.",
                                "恢复将用所选备份替换目标配置文件；恢复接入前的原始备份将同时关闭终端接入。",
                            )),
                    );

                for (idx, bkp) in rows.iter().enumerate() {
                    let bkp_id = bkp.id.clone();
                    let target_res = target.clone();
                    card = card.child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(8.))
                            .p(px(10.))
                            .rounded(px(7.))
                            .bg(t.c("bg-subtle"))
                            .child(
                                col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(format!(
                                                "{} · {} ({})",
                                                format_utc_hm(bkp.at),
                                                bkp.reason,
                                                bkp.servers
                                            )),
                                    )
                                    .when(bkp.first, |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(t.tr(
                                                    "Original pre-takeover backup (restoring turns takeover off).",
                                                    "接入前原始备份（恢复后将同时关闭终端接入）。",
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                button_base(
                                    ("srv-bkp-restore", idx),
                                    t.tr("Restore", "恢复"),
                                    None,
                                    if bkp.first {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_servers_action(
                                        json!({
                                            "action": "servers.terminalRestore",
                                            "target": target_res,
                                            "backupId": bkp_id,
                                            "confirm": true,
                                        }),
                                        PendingKind::TerminalRestore,
                                        cx,
                                    );
                                    cx.notify();
                                })),
                            ),
                    );
                }

                card.child(
                    row().w_full().justify_end().child(
                        button_base(
                            "srv-bkp-close",
                            t.tr("Close", "关闭"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.terminal_modal = None;
                            cx.notify();
                        })),
                    ),
                )
            }
        }
    }
}
