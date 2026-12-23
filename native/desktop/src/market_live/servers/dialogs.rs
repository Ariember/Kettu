//! Interactive sub-panels & confirmation dialogs for MCP servers:
//! Install & Configure, Keys Editor, Tool Diff Review, Calls Log, Stderr Logs,
//! Advanced Settings (Projects, Endpoint & Static Headers, Run Settings),
//! Uninstall Confirmation, and OAuth Disconnect Confirmation.

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, div, px};
use gpui_component::input::InputState;
use serde_json::{Map, Value, json};

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, status_pill, text_medium,
};
use crate::host::live as host_live;
use crate::market_live::market_error_label;
use crate::ui::{col, icon, row};

use super::model::{ActivePanel, CallRange, PendingKind, ServerDetail};
use super::render::{format_bytes, format_utc_hm, section_heading};

const IDLE_MINUTES: [u32; 5] = [5, 10, 30, 60, 240];
const START_SECONDS: [u32; 5] = [15, 30, 60, 120, 300];
const RUN_MODES: [&str; 4] = ["session", "folder", "all", "agent"];

impl Workbench {
    pub(super) fn render_servers_active_panel(
        &self,
        panel: ActivePanel,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        if matches!(panel, ActivePanel::BundleInstall) {
            return self.render_bundle_panel(narrow, cx);
        }
        let Some(detail) = self.live_market.servers.active_server_detail().cloned() else {
            return card_surface(self.theme).p(px(16.)).child(
                div()
                    .text_size(px(13.))
                    .text_color(self.theme.c("shell-muted"))
                    .child(self.theme.tr("No server selected.", "未选择服务器。")),
            );
        };

        match panel {
            ActivePanel::Install => self.render_install_panel(&detail, cx),
            ActivePanel::BundleInstall => self.render_bundle_panel(narrow, cx),
            ActivePanel::Keys => self.render_keys_panel(&detail, cx),
            ActivePanel::ToolDiffs => self.render_tool_diffs_panel(&detail, cx),
            ActivePanel::Calls => self.render_calls_panel(&detail, narrow, cx),
            ActivePanel::Logs => self.render_logs_panel(&detail, cx),
            ActivePanel::Settings => self.render_settings_panel(&detail, cx),
            ActivePanel::Terminal => self.render_servers_terminal_panel(narrow, cx),
            ActivePanel::UninstallConfirm => self.render_uninstall_confirm_panel(&detail, cx),
            ActivePanel::OAuthDisconnectConfirm => {
                self.render_oauth_disconnect_confirm_panel(&detail, cx)
            }
        }
    }

    fn render_install_panel(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let spec = detail.spec.as_ref();
        let has_oauth = spec.is_some_and(|s| s.has_oauth);
        let inputs = spec.map(|s| s.inputs.as_slice()).unwrap_or(&[]);
        let agents_all = self.live_market.servers.install_agents_all;

        let mut card = card_surface(t)
            .p(px(18.))
            .gap(px(14.))
            .child(section_heading(
                if t.zh {
                    format!("安装与配置 · {}", detail.title)
                } else {
                    format!("Install & configure · {}", detail.title)
                },
                t,
            ));

        if let Some(sp) = spec {
            card = card.child(
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .bg(t.c("bg-code-block"))
                    .font_family("JetBrains Mono")
                    .text_size(px(12.))
                    .text_color(t.c("shell-ink"))
                    .child(sp.runs_preview.clone()),
            );
        }

        // Agent picker
        if !detail.available_agents.is_empty() {
            let picker = col().gap(px(8.)).child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(text_medium(t.tr("Who can use it", "适用智能体")))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Who can use it", "适用智能体")),
                    )
                    .child(
                        button_base(
                            "srv-inst-agents-all",
                            if agents_all {
                                t.tr("All agents ✓", "全部智能体 ✓")
                            } else {
                                t.tr("Select all", "全选")
                            },
                            None,
                            if agents_all {
                                BtnVariant::SolidInk
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.install_agents_all =
                                !this.live_market.servers.install_agents_all;
                            cx.notify();
                        })),
                    ),
            );
            let mut pills = row().flex_wrap().gap(px(6.));
            for (idx, agent) in detail.available_agents.iter().enumerate() {
                let picked = agents_all
                    || self
                        .live_market
                        .servers
                        .install_agents_selected
                        .contains(&agent.id);
                let aid = agent.id.clone();
                pills = pills.child(
                    row()
                        .id(("srv-inst-agent", idx))
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(if picked {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if picked {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .text_size(px(12.))
                        .text_color(if picked {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .child(icon(host_live::mark(&agent.id), 13., t.c("shell-ink")))
                        .child(agent.name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_market.servers.install_agents_all {
                                this.live_market.servers.install_agents_all = false;
                            }
                            let set = &mut this.live_market.servers.install_agents_selected;
                            if set.contains(&aid) {
                                if set.len() > 1 {
                                    set.remove(&aid);
                                }
                            } else {
                                set.insert(aid.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            card = card.child(picker.child(pills));
        }

        // Inputs / secrets form
        for inp in inputs {
            if let Some(entity) = self.live_market.servers.key_inputs.get(&inp.name) {
                card = card.child(
                    col()
                        .gap(px(4.))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(text_medium(&inp.label))
                                        .text_color(t.c("shell-ink"))
                                        .child(inp.label.clone()),
                                )
                                .when(inp.required, |el| {
                                    el.child(status_pill(
                                        t,
                                        t.tr("Required", "必填"),
                                        PillTone::Warn,
                                    ))
                                })
                                .when(inp.secret, |el| {
                                    el.child(status_pill(
                                        t,
                                        t.tr("Keychain", "加密保存"),
                                        PillTone::Neutral,
                                    ))
                                }),
                        )
                        .child(kettu_input(entity, None, true, 32., t))
                        .when(!inp.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(inp.description.clone()),
                            )
                        }),
                );
            }
        }

        if let Some(err) = self.live_market.servers.form_validation_error.as_ref() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(err.clone()),
            );
        }

        let detail_submit = detail.clone();
        card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    button_base(
                        "srv-install-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.servers.active_panel = None;
                        this.live_market.servers.key_inputs.clear();
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "srv-install-submit",
                        if busy {
                            t.tr("Installing…", "安装中…")
                        } else if has_oauth {
                            t.tr("Install & sign in", "安装并登录")
                        } else {
                            t.tr("Install", "确认安装")
                        },
                        Some("Tick02Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let t = this.theme;
                        let mut values = Map::new();
                        if let Some(sp) = detail_submit.spec.as_ref() {
                            for inp in &sp.inputs {
                                let raw = this
                                    .live_market
                                    .servers
                                    .key_inputs
                                    .get(&inp.name)
                                    .map(|e| e.read(cx).value().trim().to_owned())
                                    .unwrap_or_default();
                                if inp.required && raw.is_empty() {
                                    this.live_market.servers.form_validation_error =
                                        Some(if t.zh {
                                            format!("请填写必填项：{}", inp.label)
                                        } else {
                                            format!("Required field missing: {}", inp.label)
                                        });
                                    cx.notify();
                                    return;
                                }
                                if !raw.is_empty() {
                                    values.insert(inp.name.clone(), Value::String(raw));
                                }
                            }
                        }
                        this.live_market.servers.form_validation_error = None;
                        let agents = if this.live_market.servers.install_agents_all {
                            json!("all")
                        } else {
                            let list: Vec<String> = this
                                .live_market
                                .servers
                                .install_agents_selected
                                .iter()
                                .cloned()
                                .collect();
                            json!(list)
                        };
                        let connect = detail_submit.spec.as_ref().is_some_and(|s| s.has_oauth);
                        if let Some(lid) = detail_submit.listing_id.clone() {
                            this.send_servers_action(
                                json!({
                                    "action": "servers.installCommunity",
                                    "listingId": lid,
                                    "agents": agents,
                                    "values": values,
                                    "connectOAuth": connect,
                                    "update": false,
                                }),
                                PendingKind::InstallCommunity,
                                cx,
                            );
                        } else {
                            let sid = detail_submit.server_id.clone();
                            this.send_servers_action(
                                json!({
                                    "action": "servers.install",
                                    "serverId": sid,
                                    "agents": agents,
                                    "values": values,
                                    "connectOAuth": connect,
                                }),
                                PendingKind::Install,
                                cx,
                            );
                        }
                        cx.notify();
                    })),
                ),
        )
    }

    fn render_keys_panel(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let inputs = detail
            .spec
            .as_ref()
            .map(|s| s.inputs.as_slice())
            .unwrap_or(&[]);

        let mut card = card_surface(t)
            .p(px(18.))
            .gap(px(14.))
            .child(section_heading(
                if t.zh {
                    format!("修改密钥与参数 · {}", detail.title)
                } else {
                    format!("Change keys & values · {}", detail.title)
                },
                t,
            ))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Enter a new value to replace an existing secret, or click Clear to remove it. Existing secrets are never shown.",
                        "输入新值即可替换已存密钥，点击清除可移除。已保存的密钥永远不会明文回显。",
                    )),
            );

        for (idx, inp) in inputs.iter().enumerate() {
            let cleared = self.live_market.servers.key_cleared.contains(&inp.name);
            let name_clear = inp.name.clone();
            if let Some(entity) = self.live_market.servers.key_inputs.get(&inp.name) {
                let status_badge = if cleared {
                    status_pill(t, t.tr("Will clear", "待清除"), PillTone::Bad)
                } else if inp.is_set {
                    status_pill(t, t.tr("Set", "已设置"), PillTone::Ok)
                } else {
                    status_pill(t, t.tr("Not set", "未设置"), PillTone::Neutral)
                };
                card = card.child(
                    col()
                        .gap(px(5.))
                        .child(
                            row()
                                .justify_between()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(text_medium(&inp.label))
                                                .text_color(t.c("shell-ink"))
                                                .child(inp.label.clone()),
                                        )
                                        .child(status_badge),
                                )
                                .when(inp.is_set, |el| {
                                    el.child(
                                        button_base(
                                            ("srv-key-clear", idx),
                                            if cleared {
                                                t.tr("Undo clear", "撤销清除")
                                            } else {
                                                t.tr("Clear", "清除")
                                            },
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if !this
                                                    .live_market
                                                    .servers
                                                    .key_cleared
                                                    .remove(&name_clear)
                                                {
                                                    this.live_market
                                                        .servers
                                                        .key_cleared
                                                        .insert(name_clear.clone());
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .child(kettu_input(entity, None, true, 32., t)),
                );
            }
        }

        let sid = detail.server_id.clone();
        let input_names: Vec<String> = inputs.iter().map(|i| i.name.clone()).collect();
        card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    button_base(
                        "srv-keys-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.servers.active_panel = None;
                        this.live_market.servers.key_inputs.clear();
                        this.live_market.servers.key_cleared.clear();
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "srv-keys-save",
                        if busy {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Save keys", "保存密钥")
                        },
                        Some("Key01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut values = Map::new();
                        for name in &input_names {
                            if this.live_market.servers.key_cleared.contains(name) {
                                values.insert(name.clone(), Value::Null);
                                continue;
                            }
                            if let Some(ent) = this.live_market.servers.key_inputs.get(name) {
                                let text = ent.read(cx).value().trim().to_owned();
                                if !text.is_empty() {
                                    values.insert(name.clone(), Value::String(text));
                                }
                            }
                        }
                        if values.is_empty() {
                            this.live_market.servers.active_panel = None;
                            cx.notify();
                            return;
                        }
                        this.send_servers_action(
                            json!({
                                "action": "servers.setKeys",
                                "serverId": sid,
                                "values": values,
                            }),
                            PendingKind::SetKeys,
                            cx,
                        );
                        cx.notify();
                    })),
                ),
        )
    }

    fn render_tool_diffs_panel(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let Some(changes) = detail.tool_changes.as_ref() else {
            return card_surface(t).p(px(16.)).child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("No pending tool changes.", "暂无待审核的工具变更。")),
            );
        };

        let mut card = card_surface(t)
            .p(px(18.))
            .gap(px(12.))
            .child(section_heading(
                if t.zh {
                    format!("审核工具变更 · {}", detail.title)
                } else {
                    format!("Review tool changes · {}", detail.title)
                },
                t,
            ));

        for (idx, diff) in changes.diffs.iter().enumerate() {
            let selectable = diff.kind == "added" || diff.kind == "changed";
            let selected = self.live_market.servers.diff_selected.contains(&diff.name);
            let name_toggle = diff.name.clone();
            let tone = match diff.kind.as_str() {
                "added" => PillTone::Ok,
                "removed" => PillTone::Bad,
                _ => PillTone::Warn,
            };
            card = card.child(
                col()
                    .w_full()
                    .p(px(12.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(diff.name.clone()),
                                    )
                                    .child(status_pill(t, diff.kind.clone(), tone)),
                            )
                            .when(selectable, |el| {
                                el.child(
                                    button_base(
                                        ("srv-diff-pick", idx),
                                        if selected {
                                            t.tr("Accept ✓", "已勾选 ✓")
                                        } else {
                                            t.tr("Skip", "跳过")
                                        },
                                        None,
                                        if selected {
                                            BtnVariant::Primary
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !this
                                                .live_market
                                                .servers
                                                .diff_selected
                                                .remove(&name_toggle)
                                            {
                                                this.live_market
                                                    .servers
                                                    .diff_selected
                                                    .insert(name_toggle.clone());
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .when(diff.kind == "removed", |el| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "Removed from this server's tool list.",
                                    "已从该服务器的工具列表中移除。",
                                )),
                        )
                    })
                    .when(diff.kind != "removed" && diff.description_changed, |el| {
                        el.child(
                            col()
                                .gap(px(4.))
                                .when_some(
                                    diff.before_description.as_deref().filter(|s| !s.is_empty()),
                                    |c, before| {
                                        c.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("tone-red"))
                                                .child(format!(
                                                    "{}: {before}",
                                                    t.tr("Before", "变更前")
                                                )),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-ink"))
                                        .child(diff.after_description.clone().unwrap_or_default()),
                                ),
                        )
                    })
                    .when(diff.kind != "removed" && diff.schema_changed, |el| {
                        el.child(
                            col()
                                .gap(px(4.))
                                .when_some(
                                    diff.before_schema.as_deref().filter(|s| !s.is_empty()),
                                    |c, before| {
                                        c.child(
                                            div()
                                                .p(px(8.))
                                                .rounded(px(6.))
                                                .bg(t.c("tone-red-fill"))
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.))
                                                .text_color(t.c("shell-muted"))
                                                .child(before.to_owned()),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .p(px(8.))
                                        .rounded(px(6.))
                                        .bg(t.c("bg-code-block"))
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-ink"))
                                        .child(diff.after_schema.clone().unwrap_or_default()),
                                ),
                        )
                    }),
            );
        }

        let sid = detail.server_id.clone();
        let handle = changes.diff_review_handle.clone();
        let can_accept = handle.is_some()
            && !changes.truncated
            && !self.live_market.servers.diff_selected.is_empty();

        card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    button_base(
                        "srv-diffs-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_market.servers.active_panel = None;
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "srv-diffs-accept",
                        if busy {
                            t.tr("Accepting…", "提交中…")
                        } else {
                            t.tr("Accept selected tools", "确认接受所选工具")
                        },
                        Some("Shield01Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!can_accept || busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(h) = handle.clone() else {
                            return;
                        };
                        let names: Vec<String> = this
                            .live_market
                            .servers
                            .diff_selected
                            .iter()
                            .cloned()
                            .collect();
                        if names.is_empty() {
                            return;
                        }
                        this.send_servers_action(
                            json!({
                                "action": "servers.acceptTools",
                                "serverId": sid,
                                "handle": h,
                                "names": names,
                                "confirm": true,
                            }),
                            PendingKind::AcceptTools,
                            cx,
                        );
                        cx.notify();
                    })),
                ),
        )
    }

    fn render_calls_panel(
        &self,
        detail: &ServerDetail,
        _narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sid = detail.server_id.clone();
        let loading = self.live_market.servers.is_calls_loading();
        let failed_only = self.live_market.servers.calls_failed_only;
        let range = self.live_market.servers.calls_range;

        let sid_all = sid.clone();
        let sid_fail = sid.clone();
        let sid_search = sid.clone();

        let mut toolbar = row()
            .w_full()
            .flex_wrap()
            .gap(px(6.))
            .child(
                button_base(
                    "srv-calls-all",
                    t.tr("All", "全部"),
                    None,
                    if !failed_only {
                        BtnVariant::SolidInk
                    } else {
                        BtnVariant::Secondary
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_market.servers.calls_failed_only = false;
                    this.request_server_calls(sid_all.clone(), cx);
                    cx.notify();
                })),
            )
            .child(
                button_base(
                    "srv-calls-failed",
                    t.tr("Failed", "仅失败"),
                    None,
                    if failed_only {
                        BtnVariant::SolidInk
                    } else {
                        BtnVariant::Secondary
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_market.servers.calls_failed_only = true;
                    this.request_server_calls(sid_fail.clone(), cx);
                    cx.notify();
                })),
            );

        for (idx, r) in CallRange::ALL.into_iter().enumerate() {
            let sid_r = sid.clone();
            let lbl = match r {
                CallRange::Hour => t.tr("1h", "1 小时"),
                CallRange::Day => t.tr("24h", "24 小时"),
                CallRange::Week => t.tr("7d", "7 天"),
                CallRange::Month => t.tr("30d", "30 天"),
            };
            toolbar = toolbar.child(
                button_base(
                    ("srv-calls-range", idx),
                    lbl,
                    None,
                    if range == r {
                        BtnVariant::Primary
                    } else {
                        BtnVariant::Ghost
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_market.servers.calls_range = r;
                    this.request_server_calls(sid_r.clone(), cx);
                    cx.notify();
                })),
            );
        }

        if let Some(search) = self.live_market.servers.calls_search.as_ref() {
            toolbar = toolbar
                .child(div().flex_1().min_w(px(150.)).child(kettu_input(
                    search,
                    Some("Search01Icon"),
                    true,
                    28.,
                    t,
                )))
                .child(
                    button_base(
                        "srv-calls-refresh",
                        if loading {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Query", "查询")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_server_calls(sid_search.clone(), cx);
                        cx.notify();
                    })),
                );
        }

        let mut card = card_surface(t)
            .p(px(16.))
            .gap(px(12.))
            .child(section_heading(
                if t.zh {
                    format!("最近调用记录 · {}", detail.title)
                } else {
                    format!("Recent calls · {}", detail.title)
                },
                t,
            ))
            .child(toolbar);

        if let Some(err) = self.live_market.servers.calls_error.as_ref() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(market_error_label(err, t)),
            );
        } else if !self.live_market.servers.calls_loaded {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading call history…", "正在加载调用记录…")),
            );
        } else if self.live_market.servers.calls.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No matching tool calls in this window.",
                        "该时间范围内暂无匹配的工具调用。",
                    )),
            );
        } else {
            let mut list = col()
                .w_full()
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"));
            for (idx, call) in self.live_market.servers.calls.iter().enumerate() {
                let is_failed = call.result != "ok";
                let expanded = self.live_market.servers.expanded_call == Some(idx);
                let origin = if let Some(app) = call.app.as_deref() {
                    app.to_owned()
                } else if let Some(ag) = call.agent_id.as_deref() {
                    if call.in_session {
                        ag.to_owned()
                    } else {
                        format!("{ag} (CLI)")
                    }
                } else {
                    t.tr("Terminal", "终端").to_owned()
                };
                list =
                    list.child(
                        col()
                            .w_full()
                            .when(idx > 0, |el| {
                                el.border_t_1().border_color(t.c("border-subtle"))
                            })
                            .child(
                                row()
                                    .id(("srv-call-row", idx))
                                    .w_full()
                                    .px(px(12.))
                                    .py(px(8.))
                                    .justify_between()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .when(is_failed, |el| el.cursor_pointer())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if is_failed {
                                            this.live_market.servers.expanded_call =
                                                if this.live_market.servers.expanded_call
                                                    == Some(idx)
                                                {
                                                    None
                                                } else {
                                                    Some(idx)
                                                };
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(format_utc_hm(call.at)),
                                            )
                                            .child(
                                                div()
                                                    .font_family("JetBrains Mono")
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-ink"))
                                                    .child(call.tool.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(origin),
                                            ),
                                    )
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(format!(
                                                        "{} ms · {}",
                                                        call.ms,
                                                        format_bytes(call.bytes)
                                                    )),
                                            )
                                            .child(status_pill(
                                                t,
                                                call.result.clone(),
                                                if is_failed {
                                                    PillTone::Bad
                                                } else {
                                                    PillTone::Ok
                                                },
                                            )),
                                    ),
                            )
                            .when(expanded && is_failed, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .px(px(12.))
                                        .py(px(8.))
                                        .bg(t.c("tone-red-fill"))
                                        .text_size(px(12.))
                                        .text_color(t.c("tone-red"))
                                        .child(call.error.clone().unwrap_or_else(|| {
                                            t.tr("Tool call failed.", "工具调用失败。").to_owned()
                                        })),
                                )
                            }),
                    );
            }
            card = card.child(list);
        }

        card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("shell-faint"))
                .child(t.tr(
                    "Metadata only: tool arguments and outputs stay in their sessions.",
                    "仅展示调用元数据，参数与返回值保留在原会话中。",
                )),
        )
    }

    fn render_logs_panel(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let sid = detail.server_id.clone();
        let loading = self.live_market.servers.is_logs_loading();

        let mut wrap = col().w_full().gap(px(14.));
        if !detail.instances.is_empty() {
            wrap = wrap.child(self.render_instances_section(detail, cx));
        }

        let sid_ref = sid.clone();
        let mut card = card_surface(t).p(px(16.)).gap(px(12.)).child(
            row()
                .w_full()
                .justify_between()
                .child(section_heading(
                    if t.zh {
                        format!("标准错误日志 · {}", detail.title)
                    } else {
                        format!("Process stderr logs · {}", detail.title)
                    },
                    t,
                ))
                .child(
                    button_base(
                        "srv-logs-refresh",
                        if loading {
                            t.tr("Loading…", "加载中…")
                        } else {
                            t.tr("Refresh", "刷新")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_server_logs(sid_ref.clone(), cx);
                        cx.notify();
                    })),
                ),
        );

        if let Some(err) = self.live_market.servers.logs_error.as_ref() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(market_error_label(err, t)),
            );
        } else if !self.live_market.servers.logs_loaded {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading process logs…", "正在加载进程日志…")),
            );
        } else if self.live_market.servers.logs.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("No stderr logs captured yet.", "暂无捕获的标准错误日志。")),
            );
        } else {
            if self.live_market.servers.logs.len() > 1 {
                let selected = self.live_market.servers.selected_log_index;
                card = card.child(
                    row().flex_wrap().gap(px(6.)).children(
                        self.live_market
                            .servers
                            .logs
                            .iter()
                            .enumerate()
                            .map(|(i, log)| {
                                let lbl = if log.folder_label.is_empty() {
                                    format!("#{}", i + 1)
                                } else {
                                    log.folder_label.clone()
                                };
                                button_base(
                                    ("srv-log-tab", i),
                                    lbl,
                                    None,
                                    if selected == i {
                                        BtnVariant::SolidInk
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.live_market.servers.selected_log_index = i;
                                        cx.notify();
                                    },
                                ))
                            }),
                    ),
                );
            }
            if let Some(entry) = self
                .live_market
                .servers
                .logs
                .get(self.live_market.servers.selected_log_index)
            {
                card = card.child(
                    div()
                        .w_full()
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(t.c("bg-code-block"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.5))
                        .line_height(px(17.))
                        .text_color(t.c("shell-ink"))
                        .child(if entry.text.trim().is_empty() {
                            t.tr("(empty stderr output)", "（无日志输出）").to_owned()
                        } else {
                            entry.text.clone()
                        }),
                );
            }
        }

        card = card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("shell-faint"))
                .child(t.tr(
                    "Secrets and keys are automatically masked by the host.",
                    "密钥与敏感凭据已由宿主机自动脱敏。",
                )),
        );

        wrap.child(card)
    }

    fn render_settings_panel(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(inst) = detail.installed.as_ref() else {
            return card_surface(t).p(px(16.));
        };
        let busy = self.live_market.servers.is_mutating();
        let sid = detail.server_id.clone();
        let is_stdio = detail.spec.as_ref().is_some_and(|s| s.spec_type == "stdio");
        let can_edit_http = !is_stdio && inst.can_edit_endpoint;

        let mut stack = col().w_full().gap(px(16.));

        // 1. Projects scope
        let proj_mode = inst.projects.mode.as_str();
        let mut proj_card = card_surface(t)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(t.tr("Projects", "生效项目范围"), t));
        let mut mode_row = row().flex_wrap().gap(px(6.));
        for (idx, (m, lbl)) in [
            ("all", t.tr("Every project", "所有项目")),
            ("only", t.tr("Only selected", "仅所选项目")),
            ("except", t.tr("Except selected", "排除所选项目")),
        ]
        .into_iter()
        .enumerate()
        {
            let sid_m = sid.clone();
            let handles = inst.projects.selected_handles.clone();
            mode_row = mode_row.child(
                button_base(
                    ("srv-proj-mode", idx),
                    lbl,
                    None,
                    if proj_mode == m {
                        BtnVariant::SolidInk
                    } else {
                        BtnVariant::Secondary
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_servers_action(
                        json!({
                            "action": "servers.setProjects",
                            "serverId": sid_m,
                            "mode": m,
                            "projectHandles": handles,
                        }),
                        PendingKind::Mutate,
                        cx,
                    );
                    cx.notify();
                })),
            );
        }
        proj_card = proj_card.child(mode_row);

        if proj_mode != "all" {
            let mut proj_pills = row().flex_wrap().gap(px(6.));
            for (idx, proj) in detail.available_projects.iter().enumerate() {
                let picked = inst
                    .projects
                    .selected_handles
                    .iter()
                    .any(|h| h == &proj.handle);
                let sid_p = sid.clone();
                let mode_owned = proj_mode.to_owned();
                let current_handles = inst.projects.selected_handles.clone();
                let h = proj.handle.clone();
                proj_pills = proj_pills.child(
                    button_base(
                        ("srv-proj-item", idx),
                        if picked {
                            format!("{} ✓", proj.name)
                        } else {
                            proj.name.clone()
                        },
                        None,
                        if picked {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut next = current_handles.clone();
                        if picked {
                            next.retain(|x| x != &h);
                        } else {
                            next.push(h.clone());
                        }
                        this.send_servers_action(
                            json!({
                                "action": "servers.setProjects",
                                "serverId": sid_p,
                                "mode": mode_owned,
                                "projectHandles": next,
                            }),
                            PendingKind::Mutate,
                            cx,
                        );
                        cx.notify();
                    })),
                );
            }
            proj_card = proj_card.child(proj_pills);
        }
        stack = stack.child(proj_card);

        // 2. Endpoint / Command editor
        if let Some(ep_input) = self.live_market.servers.endpoint_input.as_ref() {
            let mut ep_card = card_surface(t)
                .p(px(16.))
                .gap(px(10.))
                .child(section_heading(
                    if is_stdio {
                        t.tr("Command & arguments", "启动命令与参数")
                    } else {
                        t.tr("Endpoint URL & headers", "远端地址与请求头")
                    },
                    t,
                ));
            ep_card = ep_card.child(kettu_input(ep_input, None, false, 32., t));

            if can_edit_http {
                let mut hdr_col = col().gap(px(8.)).child(
                    row()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Static HTTP headers", "静态 HTTP 请求头")),
                        )
                        .child(
                            button_base(
                                "srv-add-header",
                                t.tr("Add header", "添加请求头"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    let t = this.theme;
                                    let n = cx.new(|cx| {
                                        InputState::new(window, cx)
                                            .placeholder(t.tr("Header name", "请求头名称"))
                                    });
                                    let v = cx.new(|cx| {
                                        InputState::new(window, cx)
                                            .placeholder(t.tr("Header value", "请求头值"))
                                    });
                                    this.live_market.servers.header_inputs.push((n, v));
                                    cx.notify();
                                },
                            )),
                        ),
                );
                for (idx, (n_in, v_in)) in self.live_market.servers.header_inputs.iter().enumerate()
                {
                    hdr_col = hdr_col.child(
                        row()
                            .w_full()
                            .gap(px(6.))
                            .child(div().flex_1().child(kettu_input(n_in, None, false, 30., t)))
                            .child(div().flex_1().child(kettu_input(v_in, None, false, 30., t)))
                            .child(
                                button_base(
                                    ("srv-rm-header", idx),
                                    t.tr("Remove", "移除"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if idx < this.live_market.servers.header_inputs.len() {
                                            this.live_market.servers.header_inputs.remove(idx);
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                    );
                }
                ep_card = ep_card.child(hdr_col);
            }

            let show_detect = !is_stdio
                && !detail.spec.as_ref().is_some_and(|s| s.has_oauth)
                && detail.can_mutate;
            if inst.can_edit_endpoint || show_detect {
                let sid_ep = sid.clone();
                let sid_det = sid.clone();
                ep_card = ep_card.child(
                    row()
                        .justify_end()
                        .gap(px(8.))
                        .when(show_detect, |el| {
                            el.child(
                                button_base(
                                    "srv-ep-detect-signin",
                                    if busy {
                                        t.tr("Checking…", "探测中…")
                                    } else {
                                        t.tr("Detect sign-in", "探测登录方式")
                                    },
                                    Some("Key01Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.send_servers_action(
                                            json!({
                                                "action": "servers.detectSignIn",
                                                "serverId": sid_det,
                                                "autoConnect": true,
                                            }),
                                            PendingKind::DetectSignIn,
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .when(inst.can_edit_endpoint, |el| {
                            el.child(
                                button_base(
                                    "srv-save-endpoint",
                                    if busy {
                                        t.tr("Saving…", "保存中…")
                                    } else {
                                        t.tr("Save endpoint", "保存地址/命令")
                                    },
                                    Some("Tick02Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let val = this
                                            .live_market
                                            .servers
                                            .endpoint_input
                                            .as_ref()
                                            .map(|i| i.read(cx).value().trim().to_owned())
                                            .unwrap_or_default();
                                        if val.is_empty() {
                                            return;
                                        }
                                        let payload = if is_stdio {
                                            json!({
                                                "action": "servers.setEndpoint",
                                                "serverId": sid_ep,
                                                "commandLine": val,
                                            })
                                        } else {
                                            let hdrs: Vec<Value> = this
                                                .live_market
                                                .servers
                                                .header_inputs
                                                .iter()
                                                .map(|(n, v)| {
                                                    json!({
                                                        "name": n.read(cx).value().trim(),
                                                        "value": v.read(cx).value().to_string(),
                                                    })
                                                })
                                                .collect();
                                            json!({
                                                "action": "servers.setEndpoint",
                                                "serverId": sid_ep,
                                                "url": val,
                                                "headers": hdrs,
                                                "detectSignIn": true,
                                            })
                                        };
                                        this.send_servers_action(payload, PendingKind::Mutate, cx);
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                );
            }
            stack = stack.child(ep_card);
        }

        // 3. Run settings (mode, idleMinutes, startSeconds)
        let mut run_card = card_surface(t)
            .p(px(16.))
            .gap(px(12.))
            .child(section_heading(t.tr("Run settings", "进程运行策略"), t));
        if is_stdio {
            let mut mode_btns = row().flex_wrap().gap(px(6.));
            for (idx, mode) in RUN_MODES.into_iter().enumerate() {
                let sid_rm = sid.clone();
                let active = inst.run.mode == mode;
                let lbl = match mode {
                    "session" => t.tr("Per session", "按会话隔离"),
                    "folder" => t.tr("Per folder", "按项目目录共享"),
                    "all" => t.tr("Shared all", "全局共享"),
                    _ => t.tr("By agent", "交由智能体自启"),
                };
                mode_btns = mode_btns.child(
                    button_base(
                        ("srv-run-mode", idx),
                        lbl,
                        None,
                        if active {
                            BtnVariant::SolidInk
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_servers_action(
                            json!({
                                "action": "servers.setRun",
                                "serverId": sid_rm,
                                "mode": mode,
                            }),
                            PendingKind::Mutate,
                            cx,
                        );
                        cx.notify();
                    })),
                );
            }
            run_card = run_card.child(mode_btns);

            let mut idle_row = row().flex_wrap().gap(px(6.)).child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Idle timeout:", "空闲自动回收：")),
            );
            for (idx, mins) in IDLE_MINUTES.into_iter().enumerate() {
                let sid_im = sid.clone();
                let active = inst.run.idle_minutes == mins;
                let lbl = if mins >= 60 {
                    format!("{}h", mins / 60)
                } else {
                    format!("{mins}m")
                };
                idle_row = idle_row.child(
                    button_base(
                        ("srv-run-idle", idx),
                        lbl,
                        None,
                        if active {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_servers_action(
                            json!({
                                "action": "servers.setRun",
                                "serverId": sid_im,
                                "idleMinutes": mins,
                            }),
                            PendingKind::Mutate,
                            cx,
                        );
                        cx.notify();
                    })),
                );
            }
            run_card = run_card.child(idle_row);
        }

        let mut start_row = row().flex_wrap().gap(px(6.)).child(
            div()
                .text_size(px(12.))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Startup timeout:", "启动超时：")),
        );
        for (idx, secs) in START_SECONDS.into_iter().enumerate() {
            let sid_ss = sid.clone();
            let active = inst.run.start_seconds == secs;
            let lbl = if secs >= 60 {
                format!("{}m", secs / 60)
            } else {
                format!("{secs}s")
            };
            start_row = start_row.child(
                button_base(
                    ("srv-run-start", idx),
                    lbl,
                    None,
                    if active {
                        BtnVariant::Primary
                    } else {
                        BtnVariant::Ghost
                    },
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send_servers_action(
                        json!({
                            "action": "servers.setRun",
                            "serverId": sid_ss,
                            "startSeconds": secs,
                        }),
                        PendingKind::Mutate,
                        cx,
                    );
                    cx.notify();
                })),
            );
        }
        run_card = run_card.child(start_row);
        stack.child(run_card)
    }

    fn render_uninstall_confirm_panel(&self, detail: &ServerDetail, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let sid = detail.server_id.clone();

        card_surface(t)
            .p(px(18.))
            .gap(px(12.))
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("Delete02Icon", 16., t.c("tone-red")))
                    .child(section_heading(
                        if t.zh {
                            format!("确认卸载「{}」？", detail.title)
                        } else {
                            format!("Uninstall \"{}\"?", detail.title)
                        },
                        t,
                    )),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Agents on this computer will immediately lose access to this server, and its stored keys and OAuth sign-in will be removed.",
                        "本机智能体将立即停止使用此服务器，同时清除已保存的密钥与 OAuth 登录凭据。",
                    )),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "srv-uninst-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.active_panel = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "srv-uninst-confirm",
                            if busy {
                                t.tr("Uninstalling…", "卸载中…")
                            } else {
                                t.tr("Uninstall", "确认卸载")
                            },
                            Some("Delete02Icon"),
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({
                                    "action": "servers.uninstall",
                                    "serverId": sid,
                                    "confirm": true,
                                }),
                                PendingKind::Uninstall,
                                cx,
                            );
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_oauth_disconnect_confirm_panel(
        &self,
        detail: &ServerDetail,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let sid = detail.server_id.clone();

        card_surface(t)
            .p(px(18.))
            .gap(px(12.))
            .border_color(t.c("tone-red-edge"))
            .child(section_heading(
                if t.zh {
                    format!("断开「{}」的 OAuth 授权？", detail.title)
                } else {
                    format!("Disconnect OAuth for \"{}\"?", detail.title)
                },
                t,
            ))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Clears stored OAuth tokens while keeping the server configuration. You can sign in again anytime.",
                        "将清除已保存的 OAuth 令牌但保留服务器配置，随时可重新登录授权。",
                    )),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "srv-oauth-disc-cancel",
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.servers.active_panel = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "srv-oauth-disc-confirm",
                            if busy {
                                t.tr("Disconnecting…", "断开中…")
                            } else {
                                t.tr("Disconnect", "确认断开")
                            },
                            None,
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_servers_action(
                                json!({
                                    "action": "servers.oauthDisconnect",
                                    "serverId": sid,
                                    "confirm": true,
                                }),
                                PendingKind::OAuthDisconnect,
                                cx,
                            );
                            cx.notify();
                        })),
                    ),
            )
    }
}
