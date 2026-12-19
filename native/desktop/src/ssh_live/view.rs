//! GPUI view for Managed SSH Servers embedded in Settings › Developer tools.
use gpui::{
    Context, Div, Entity, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use super::{
    AgentPreset, ConfirmAction, CredKind, CredentialDraft, ImportBatch, ServerDraft,
    ServerFormMode, Snapshot, SshAgentProvider, SshAuthType, SshCredential, SshServer, SshSignIn,
    SshTier, safe_error_text,
};
use crate::{
    Workbench,
    settings::{
        SectionId,
        controls::{
            PillTone, card, danger_btn, ghost_btn, group_head, primary_btn, secondary_btn,
            segmented, setting_block_row, setting_row, status_pill, switch_btn,
        },
    },
    ui::{Theme, col, row},
};

fn field_input(t: Theme, label: &str, state: &Entity<InputState>, mono: bool) -> Div {
    col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div()
                .h(px(30.))
                .px(px(9.))
                .rounded(px(7.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .flex()
                .items_center()
                .when(mono, |el| el.font_family("JetBrains Mono"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(state)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .px_0()
                        .py_0()
                        .w_full(),
                ),
        )
}

fn auth_label(cred: &SshCredential, t: Theme) -> &'static str {
    match cred.auth_type {
        SshAuthType::SshAgent => match cred.agent_provider {
            Some(SshAgentProvider::OnePassword) => "1Password SSH Agent",
            Some(SshAgentProvider::Custom) => t.tr("Custom SSH Agent", "自定义 SSH Agent"),
            _ => t.tr("System SSH Agent", "系统 SSH Agent"),
        },
        SshAuthType::KeyFile => t.tr("Local key file", "本机密钥文件"),
        SshAuthType::ManagedKey => t.tr("Managed key", "托管私钥"),
        SshAuthType::ManagedPassword => t.tr("Password", "密码"),
    }
}

fn audit_action_label(action: &str, t: Theme) -> &'static str {
    match action {
        "grant" => t.tr("Grant", "授权"),
        "revoke" => t.tr("Revoke", "撤销"),
        "read_file" => t.tr("Read file", "读文件"),
        "exec" => t.tr("Exec", "执行"),
        "list_ports" => t.tr("List ports", "查端口"),
        "port_forward" => t.tr("Port forward", "端口转发"),
        "blocked" => t.tr("Blocked", "已拦截"),
        _ => t.tr("SSH", "SSH"),
    }
}

fn format_audit_time(ts_ms: i64) -> String {
    let secs = (ts_ms / 1000).max(0);
    let h = (secs / 3600) % 24;
    let m = (secs / 60) % 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02} UTC")
}

impl Workbench {
    pub(crate) fn render_live_ssh_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_ssh_loaded(cx);
        let t = self.theme;
        let state = self.settings.row_state();
        let busy = self.live_ssh.busy();
        let snap = self.live_ssh.snapshot.clone();
        let load_error = self.live_ssh.load_error.clone();
        let notice = self.live_ssh.notice.clone();
        let confirm = self.live_ssh.confirm.clone();
        let import_batch = self.live_ssh.import_batch.clone();
        let server_draft = self.live_ssh.server_draft.clone();
        let cred_draft = self.live_ssh.cred_draft.clone();
        let form_error = self.live_ssh.form_error.clone();
        let show_audit = self.live_ssh.show_audit;

        let refresh_btn = secondary_btn(
            t,
            "btn-ssh-refresh",
            t.tr("Refresh", "刷新"),
            Some("RefreshIcon"),
            cx,
            |this, _, cx| this.load_live_ssh(cx),
        );

        let header = group_head(
            t,
            t.tr("Managed SSH servers", "托管 SSH 服务器"),
            snap.as_ref().map(|s| s.servers.len()),
            Some(refresh_btn.into_any_element()),
            None,
        );

        let mut root = col().child(header);

        if let Some((ok, code)) = notice {
            let msg = if ok {
                t.tr("SSH settings saved.", "SSH 设置已保存。")
            } else {
                safe_error_text(&code, t)
            };
            root = root.child(
                row()
                    .mt(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .justify_between()
                    .bg(if ok {
                        t.c("success-tint")
                    } else {
                        t.c("settings-warn-bg")
                    })
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(if ok {
                                t.c("success")
                            } else {
                                t.c("settings-warn-ink")
                            })
                            .child(SharedString::from(msg)),
                    )
                    .child(ghost_btn(
                        t,
                        "btn-ssh-dismiss-notice",
                        t.tr("Dismiss", "关闭"),
                        cx,
                        |this, _, cx| {
                            this.live_ssh.notice = None;
                            cx.notify();
                        },
                    )),
            );
        }

        if let Some(code) = load_error {
            return root.child(card(t, false).child(setting_row(
                t,
                "devtools-ssh-error",
                state,
                true,
                t.tr("Managed SSH unavailable", "托管 SSH 不可用"),
                Some(safe_error_text(&code, t)),
                secondary_btn(
                    t,
                    "btn-ssh-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    |this, _, cx| this.load_live_ssh(cx),
                ),
            )));
        }

        let Some(snap) = snap else {
            return root.child(card(t, false).child(setting_row(
                t,
                "devtools-ssh-loading",
                state,
                true,
                t.tr("Managed SSH servers", "托管 SSH 服务器"),
                Some(t.tr("Loading local SSH configuration…", "正在读取本机 SSH 配置…")),
                status_pill(t, PillTone::Neutral, t.tr("Loading", "载入中")),
            )));
        };

        // 1. Master enable toggle (explicit confirm) + leases/forwards jump row.
        let toggle_ctrl = if let Some(ConfirmAction::ToggleEnabled(next_enabled)) = confirm {
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "btn-ssh-toggle-cancel",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.confirm = None;
                        cx.notify();
                    },
                ))
                .child(primary_btn(
                    t,
                    "btn-ssh-toggle-confirm",
                    if next_enabled {
                        t.tr("Confirm enable", "确认启用")
                    } else {
                        t.tr("Confirm disable", "确认禁用")
                    },
                    None,
                    cx,
                    move |this, _, cx| this.confirm_toggle_ssh_enabled(next_enabled, cx),
                ))
                .into_any_element()
        } else {
            let next_enabled = !snap.enabled;
            switch_btn(
                t,
                "sw-live-ssh-enabled",
                snap.enabled,
                busy,
                cx,
                move |this, _, cx| {
                    this.live_ssh.confirm = Some(ConfirmAction::ToggleEnabled(next_enabled));
                    cx.notify();
                },
            )
            .into_any_element()
        };

        let lease_desc = match (snap.active_leases, snap.active_forwards) {
            (Some(l), Some(f)) => Some(format!(
                "{} {l} · {} {f}",
                t.tr("Active leases:", "活跃租约："),
                t.tr("Port forwards:", "端口转发："),
            )),
            _ => Some(
                t.tr(
                    "Review and revoke active SSH leases and port forwards.",
                    "查看并撤销当前活跃的 SSH 租约与本地端口转发。",
                )
                .to_owned(),
            ),
        };

        let mut main_card = card(t, false)
            .child(setting_row(
                t,
                "devtools-ssh-enabled",
                state,
                true,
                t.tr("Allow managed SSH tools", "启用托管 SSH 工具"),
                Some(t.tr(
                    "Keep server topology local to this profile. Disabling immediately closes active sessions.",
                    "服务器清单仅保留在当前本机配置内；禁用会立即断开活跃会话。",
                )),
                toggle_ctrl,
            ))
            .child(setting_row(
                t,
                "devtools-ssh-leases",
                state,
                false,
                t.tr("Active leases & port forwards", "活跃租约与端口转发"),
                lease_desc.as_deref(),
                secondary_btn(
                    t,
                    "btn-ssh-open-access",
                    t.tr("Manage", "管理"),
                    Some("ArrowUpRight01Icon"),
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Remote);
                        cx.notify();
                    },
                ),
            ));

        // 2. Servers list + explicit scan ssh_config & Add server buttons.
        let server_actions = row()
            .flex_wrap()
            .gap(px(6.))
            .child(secondary_btn(
                t,
                "btn-ssh-scan-config",
                t.tr("Scan ~/.ssh/config", "扫描 ~/.ssh/config"),
                Some("Folder01Icon"),
                cx,
                |this, _, cx| this.discover_ssh_config(cx),
            ))
            .child(primary_btn(
                t,
                "btn-ssh-add-server",
                t.tr("Add server", "添加服务器"),
                Some("Add01Icon"),
                cx,
                |this, window, cx| this.open_ssh_server_form(None, window, cx),
            ));

        let mut servers_body = col().gap(px(8.));
        if snap.servers.is_empty() {
            servers_body = servers_body.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No managed SSH servers yet. Scan ~/.ssh/config or add one manually.",
                        "尚未添加托管 SSH 服务器。可显式扫描 ~/.ssh/config 或手动添加。",
                    )),
            );
        } else {
            for (idx, srv) in snap.servers.iter().enumerate() {
                servers_body =
                    servers_body.child(self.render_server_row(t, idx, srv, confirm.as_ref(), cx));
            }
        }
        if let Some(batch) = import_batch.as_ref() {
            servers_body = servers_body.child(self.render_import_panel(t, batch, cx));
        }
        if let Some(draft) = server_draft.as_ref() {
            servers_body = servers_body.child(self.render_server_form(
                t,
                &snap,
                draft,
                form_error.as_deref(),
                window,
                cx,
            ));
        }
        main_card = main_card.child(setting_block_row(
            t,
            ("devtools-ssh-servers", state, false),
            (
                t.tr("Servers", "服务器"),
                Some(t.tr(
                    "Imports require your review before saving and never auto-connect or trust host keys.",
                    "导入候选需经勾选确认才会写入，且绝不自动发起连接或信任主机指纹。",
                )),
            ),
            Some(server_actions.into_any_element()),
            servers_body,
        ));

        // 3. Credentials metadata + add SSH Agent / encrypted password (no plaintext fallback).
        let cred_desc = if snap.encrypted_secrets {
            t.tr(
                "Reuse SSH Agent or local key metadata, or store encrypted secrets.",
                "可复用系统 SSH Agent 或已有本机密钥元数据，或使用系统加密存储保存密码。",
            )
        } else {
            t.tr(
                "System encryption unavailable: use SSH config or SSH Agent (plaintext secret storage is disabled).",
                "当前无可用系统加密存储：仅保留安全的系统 SSH 配置与 SSH Agent 入口（禁用明文回退）。",
            )
        };
        let add_cred_btn = secondary_btn(
            t,
            "btn-ssh-add-cred",
            t.tr("Add credential", "添加凭据"),
            Some("Add01Icon"),
            cx,
            |this, window, cx| this.open_ssh_cred_form(window, cx),
        );
        let mut creds_body = col().gap(px(8.));
        if snap.credentials.is_empty() {
            creds_body = creds_body.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No credentials yet. Servers using ~/.ssh/config need no stored credential.",
                        "暂无凭据。使用 ~/.ssh/config 的服务器无需额外存储凭据。",
                    )),
            );
        } else {
            for (idx, cred) in snap.credentials.iter().enumerate() {
                creds_body =
                    creds_body.child(self.render_cred_row(t, idx, cred, confirm.as_ref(), cx));
            }
        }
        if let Some(draft) = cred_draft.as_ref() {
            creds_body = creds_body.child(self.render_cred_form(
                t,
                snap.encrypted_secrets,
                draft,
                form_error.as_deref(),
                cx,
            ));
        }
        main_card = main_card.child(setting_block_row(
            t,
            ("devtools-ssh-creds", state, false),
            (t.tr("Credentials", "凭据"), Some(cred_desc)),
            Some(add_cred_btn.into_any_element()),
            creds_body,
        ));

        // 4. Minimal audit log (timestamp, action, server aliases, ok ONLY).
        let audit_toggle = ghost_btn(
            t,
            "btn-ssh-toggle-audit",
            if show_audit {
                t.tr("Hide", "收起")
            } else {
                t.tr("Show", "展开")
            },
            cx,
            |this, _, cx| {
                this.live_ssh.show_audit = !this.live_ssh.show_audit;
                cx.notify();
            },
        );
        let audit_body = if !show_audit {
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(format!(
                    "{} {}",
                    snap.audit.len(),
                    t.tr("recent events recorded locally.", "条最近本机审计记录。")
                ))
        } else if snap.audit.is_empty() {
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.tr("No SSH audit records yet.", "暂无 SSH 审计记录。"))
        } else {
            let mut list = col().gap(px(6.));
            for entry in snap.audit.iter().take(20) {
                let aliases = if entry.servers.is_empty() {
                    "-".to_owned()
                } else {
                    entry.servers.join(", ")
                };
                list = list.child(
                    row()
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .justify_between()
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(t.ui - 2.))
                                        .text_color(t.c("shell-muted"))
                                        .child(format_audit_time(entry.timestamp)),
                                )
                                .child(status_pill(
                                    t,
                                    PillTone::Neutral,
                                    audit_action_label(&entry.action, t),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(t.ui - 1.))
                                        .text_color(t.c("shell-ink"))
                                        .child(SharedString::from(aliases)),
                                ),
                        )
                        .child(status_pill(
                            t,
                            if entry.ok {
                                PillTone::Success
                            } else {
                                PillTone::Warning
                            },
                            if entry.ok {
                                t.tr("OK", "成功")
                            } else {
                                t.tr("Failed", "失败")
                            },
                        )),
                );
            }
            list
        };
        main_card = main_card.child(setting_block_row(
            t,
            ("devtools-ssh-audit", state, false),
            (
                t.tr("Audit log", "审计日志"),
                Some(t.tr(
                    "Shows time, action, server alias, and result only (no commands, paths, or output).",
                    "仅展示时间、动作、服务器别名与结果（不含命令、路径或输出）。",
                )),
            ),
            Some(audit_toggle.into_any_element()),
            audit_body,
        ));

        root.child(main_card)
    }

    fn render_server_row(
        &self,
        t: Theme,
        idx: usize,
        srv: &SshServer,
        confirm: Option<&ConfirmAction>,
        cx: &mut Context<Self>,
    ) -> Div {
        let confirming = matches!(confirm, Some(ConfirmAction::DeleteServer(id)) if id == &srv.id);
        let tier_is_prod = srv.tier == Some(SshTier::Production);
        let auth_tag = match srv.sign_in {
            SshSignIn::SshConfig => "ssh_config".to_owned(),
            SshSignIn::Credential => srv
                .credential_name
                .clone()
                .unwrap_or_else(|| t.tr("No credential", "未绑定凭据").to_owned()),
        };
        let addr = match srv.proxy_jump.as_deref() {
            Some(jump) if !jump.is_empty() => {
                format!("{}@{}:{} · via {jump}", srv.username, srv.host, srv.port)
            }
            _ => format!("{}@{}:{}", srv.username, srv.host, srv.port),
        };
        let status_badge = srv.check_status.as_deref().map(|st| match st {
            "ready" => (PillTone::Success, t.tr("Ready", "就绪")),
            "signin_failed" => (PillTone::Warning, t.tr("Auth failed", "认证失败")),
            "new_host_key" => (PillTone::Warning, t.tr("New key", "新指纹")),
            "host_key_changed" => (PillTone::Warning, t.tr("Key changed", "指纹变更")),
            "git_only" => (PillTone::Neutral, "Git"),
            _ => (PillTone::Warning, t.tr("Unreachable", "不可达")),
        });
        let srv_clone = srv.clone();
        let del_id = srv.id.clone();

        let actions = if confirming {
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    ("btn-ssh-del-cancel", idx),
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.confirm = None;
                        cx.notify();
                    },
                ))
                .child(danger_btn(
                    t,
                    ("btn-ssh-del-ok", idx),
                    t.tr("Confirm delete", "确认删除"),
                    true,
                    cx,
                    move |this, _, cx| this.confirm_delete_ssh_server(&del_id, cx),
                ))
        } else {
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    ("btn-ssh-edit-srv", idx),
                    t.tr("Edit", "编辑"),
                    cx,
                    move |this, window, cx| this.open_ssh_server_form(Some(&srv_clone), window, cx),
                ))
                .child(danger_btn(
                    t,
                    ("btn-ssh-del-srv", idx),
                    t.tr("Delete", "删除"),
                    false,
                    cx,
                    move |this, _, cx| {
                        this.live_ssh.confirm = Some(ConfirmAction::DeleteServer(del_id.clone()));
                        cx.notify();
                    },
                ))
        };

        row()
            .px(px(12.))
            .py(px(8.))
            .gap(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .justify_between()
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(srv.alias.clone())),
                            )
                            .child(status_pill(
                                t,
                                if tier_is_prod {
                                    PillTone::Warning
                                } else {
                                    PillTone::Neutral
                                },
                                if tier_is_prod {
                                    t.tr("Production", "生产")
                                } else {
                                    t.tr("Standard", "标准")
                                },
                            ))
                            .child(status_pill(t, PillTone::Accent, &auth_tag))
                            .when_some(status_badge, |el, (tone, lbl)| {
                                el.child(status_pill(t, tone, lbl))
                            })
                            .when(srv.has_host_key && status_badge.is_none(), |el| {
                                el.child(status_pill(
                                    t,
                                    PillTone::Success,
                                    t.tr("Verified", "已验证"),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(addr)),
                    ),
            )
            .child(actions)
    }

    fn render_import_panel(&self, t: Theme, batch: &ImportBatch, cx: &mut Context<Self>) -> Div {
        let mut box_el = col()
            .p(px(12.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr(
                                "Review ~/.ssh/config candidates",
                                "审阅 ~/.ssh/config 候选主机",
                            )),
                    )
                    .child(ghost_btn(
                        t,
                        "btn-ssh-import-close",
                        t.tr("Close", "关闭"),
                        cx,
                        |this, _, cx| {
                            this.live_ssh.import_batch = None;
                            cx.notify();
                        },
                    )),
            );

        if batch.candidates.is_empty() {
            return box_el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No importable Host entries found.",
                        "未找到可导入的 Host 配置项。",
                    )),
            );
        }

        for (idx, cand) in batch.candidates.iter().enumerate() {
            let checked = batch.selected.contains(&cand.alias);
            let alias = cand.alias.clone();
            box_el = box_el.child(
                row()
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(SharedString::from(cand.alias.clone())),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(match cand.jump_alias.as_deref() {
                                        Some(j) if !j.is_empty() => {
                                            format!(
                                                "{}@{}:{} · via {j}",
                                                cand.username, cand.host, cand.port
                                            )
                                        }
                                        _ => {
                                            format!("{}@{}:{}", cand.username, cand.host, cand.port)
                                        }
                                    })),
                            )
                            .when(cand.git_only, |el| {
                                el.child(status_pill(t, PillTone::Warning, "Git"))
                            })
                            .when(cand.already_added, |el| {
                                el.child(status_pill(t, PillTone::Neutral, t.tr("Added", "已添加")))
                            }),
                    )
                    .when(!cand.already_added, |el| {
                        el.child(secondary_btn(
                            t,
                            ("btn-ssh-cand-toggle", idx),
                            if checked {
                                t.tr("Selected", "已选")
                            } else {
                                t.tr("Select", "选择")
                            },
                            None,
                            cx,
                            move |this, _, cx| {
                                if let Some(b) = this.live_ssh.import_batch.as_mut() {
                                    if !b.selected.remove(&alias) {
                                        b.selected.insert(alias.clone());
                                    }
                                    b.confirming = false;
                                }
                                cx.notify();
                            },
                        ))
                    }),
            );
        }

        let tier_seg = segmented(
            t,
            "seg-ssh-import-tier",
            batch.tier,
            &[
                (SshTier::Standard, t.tr("Standard", "标准")),
                (SshTier::Production, t.tr("Production", "生产")),
            ],
            cx,
            |this, tier, _, cx| {
                if let Some(b) = this.live_ssh.import_batch.as_mut() {
                    b.tier = tier;
                    b.confirming = false;
                }
                cx.notify();
            },
        );
        let import_btn = if batch.confirming {
            primary_btn(
                t,
                "btn-ssh-import-confirm",
                t.tr("Confirm import", "确认导入"),
                None,
                cx,
                |this, _, cx| this.confirm_import_ssh_config(cx),
            )
        } else {
            primary_btn(
                t,
                "btn-ssh-import-stage",
                &format!(
                    "{} ({})",
                    t.tr("Import selected", "导入所选"),
                    batch.selected.len()
                ),
                None,
                cx,
                |this, _, cx| {
                    if let Some(b) = this.live_ssh.import_batch.as_mut()
                        && !b.selected.is_empty()
                    {
                        b.confirming = true;
                        cx.notify();
                    }
                },
            )
        };

        box_el.child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(tier_seg)
                .child(import_btn),
        )
    }

    fn render_server_form(
        &self,
        t: Theme,
        snap: &Snapshot,
        draft: &ServerDraft,
        form_error: Option<&str>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let title = match draft.mode {
            ServerFormMode::Add => t.tr("Add SSH server", "添加 SSH 服务器"),
            ServerFormMode::Edit(_) => t.tr("Edit SSH server", "编辑 SSH 服务器"),
        };
        let mut form = col()
            .p(px(12.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(title),
            );

        if let (Some(alias), Some(host), Some(port), Some(user), Some(note)) = (
            &self.live_ssh.alias_input,
            &self.live_ssh.host_input,
            &self.live_ssh.port_input,
            &self.live_ssh.user_input,
            &self.live_ssh.note_input,
        ) {
            form = form
                .child(field_input(t, t.tr("Alias", "别名"), alias, true))
                .child(field_input(t, t.tr("Host", "主机"), host, true))
                .child(
                    row()
                        .gap(px(8.))
                        .child(div().flex_1().child(field_input(
                            t,
                            t.tr("Username", "用户名"),
                            user,
                            true,
                        )))
                        .child(div().w(px(96.)).child(field_input(
                            t,
                            t.tr("Port", "端口"),
                            port,
                            true,
                        ))),
                )
                .child(field_input(t, t.tr("Note", "备注"), note, false));
        }

        let tier_seg = segmented(
            t,
            "seg-ssh-srv-tier",
            draft.tier,
            &[
                (SshTier::Standard, t.tr("Standard", "标准")),
                (SshTier::Production, t.tr("Production", "生产")),
            ],
            cx,
            |this, tier, _, cx| {
                if let Some(d) = this.live_ssh.server_draft.as_mut() {
                    d.tier = tier;
                    d.confirming = false;
                }
                cx.notify();
            },
        );
        let signin_seg = segmented(
            t,
            "seg-ssh-srv-signin",
            draft.sign_in,
            &[
                (SshSignIn::SshConfig, t.tr("SSH config", "系统 SSH 配置")),
                (SshSignIn::Credential, t.tr("Credential", "凭据")),
            ],
            cx,
            |this, sign_in, _, cx| {
                if let Some(d) = this.live_ssh.server_draft.as_mut() {
                    d.sign_in = sign_in;
                    d.confirming = false;
                }
                cx.notify();
            },
        );
        form = form.child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(tier_seg)
                .child(signin_seg),
        );

        if draft.sign_in == SshSignIn::Credential {
            let mut cred_bar = row().flex_wrap().gap(px(6.));
            if snap.credentials.is_empty() {
                cred_bar = cred_bar.child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "No saved credentials yet; add an SSH Agent credential below.",
                            "暂无可选凭据，请先在下方添加 SSH Agent 凭据。",
                        )),
                );
            } else {
                for (idx, cred) in snap.credentials.iter().enumerate() {
                    let selected = draft.credential_id.as_deref() == Some(cred.id.as_str());
                    let id = cred.id.clone();
                    let label = format!("{} ({})", cred.name, auth_label(cred, t));
                    cred_bar = cred_bar.child(if selected {
                        primary_btn(
                            t,
                            ("btn-ssh-pick-cred", idx),
                            &label,
                            None,
                            cx,
                            |_, _, _| {},
                        )
                    } else {
                        secondary_btn(
                            t,
                            ("btn-ssh-pick-cred", idx),
                            &label,
                            None,
                            cx,
                            move |this, _, cx| {
                                if let Some(d) = this.live_ssh.server_draft.as_mut() {
                                    d.credential_id = Some(id.clone());
                                    d.confirming = false;
                                }
                                cx.notify();
                            },
                        )
                    });
                }
            }
            form = form.child(cred_bar);
        }

        if let Some(code) = form_error {
            form = form.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("danger"))
                    .child(safe_error_text(code, t)),
            );
        }

        form.child(
            row()
                .justify_end()
                .gap(px(8.))
                .child(ghost_btn(
                    t,
                    "btn-ssh-srv-cancel",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.server_draft = None;
                        this.live_ssh.form_error = None;
                        cx.notify();
                    },
                ))
                .child(primary_btn(
                    t,
                    "btn-ssh-srv-save",
                    if draft.confirming {
                        t.tr("Confirm save", "确认保存")
                    } else {
                        t.tr("Save server", "保存服务器")
                    },
                    None,
                    cx,
                    |this, _, cx| this.submit_ssh_server_form(cx),
                )),
        )
    }

    fn render_cred_row(
        &self,
        t: Theme,
        idx: usize,
        cred: &SshCredential,
        confirm: Option<&ConfirmAction>,
        cx: &mut Context<Self>,
    ) -> Div {
        let confirming =
            matches!(confirm, Some(ConfirmAction::DeleteCredential(id)) if id == &cred.id);
        let cred_id = cred.id.clone();
        let actions = if confirming {
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    ("btn-ssh-cdel-cancel", idx),
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.confirm = None;
                        cx.notify();
                    },
                ))
                .child(danger_btn(
                    t,
                    ("btn-ssh-cdel-ok", idx),
                    t.tr("Confirm delete", "确认删除"),
                    true,
                    cx,
                    move |this, _, cx| this.confirm_delete_ssh_credential(&cred_id, cx),
                ))
        } else {
            row().child(danger_btn(
                t,
                ("btn-ssh-cdel", idx),
                t.tr("Delete", "删除"),
                false,
                cx,
                move |this, _, cx| {
                    this.live_ssh.confirm = Some(ConfirmAction::DeleteCredential(cred_id.clone()));
                    cx.notify();
                },
            ))
        };

        row()
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .justify_between()
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(cred.name.clone())),
                    )
                    .child(status_pill(t, PillTone::Neutral, auth_label(cred, t)))
                    .when_some(cred.key_algorithm.as_deref(), |el, algo| {
                        el.child(status_pill(t, PillTone::Accent, algo))
                    }),
            )
            .child(actions)
    }

    fn render_cred_form(
        &self,
        t: Theme,
        encrypted_secrets: bool,
        draft: &CredentialDraft,
        form_error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut form = col()
            .p(px(12.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(t.tr("Add SSH credential", "添加 SSH 凭据")),
            );

        if let Some(name_in) = &self.live_ssh.cred_name_input {
            form = form.child(field_input(t, t.tr("Name", "名称"), name_in, false));
        }

        if encrypted_secrets {
            form = form.child(segmented(
                t,
                "seg-ssh-cred-kind",
                draft.kind,
                &[
                    (CredKind::SshAgent, t.tr("SSH Agent", "SSH Agent")),
                    (CredKind::ManagedPassword, t.tr("Password", "密码")),
                ],
                cx,
                |this, kind, _, cx| {
                    if let Some(d) = this.live_ssh.cred_draft.as_mut() {
                        d.kind = kind;
                        d.confirming = false;
                    }
                    cx.notify();
                },
            ));
        }

        match draft.kind {
            CredKind::SshAgent => {
                form = form.child(segmented(
                    t,
                    "seg-ssh-agent-preset",
                    draft.agent_preset,
                    &[
                        (AgentPreset::System, t.tr("System agent", "系统 Agent")),
                        (AgentPreset::OnePassword, "1Password"),
                    ],
                    cx,
                    |this, preset, _, cx| {
                        if let Some(d) = this.live_ssh.cred_draft.as_mut() {
                            d.agent_preset = preset;
                            d.confirming = false;
                        }
                        cx.notify();
                    },
                ));
            }
            CredKind::ManagedPassword => {
                if let Some(secret_in) = &self.live_ssh.cred_secret_input {
                    form = form.child(field_input(t, t.tr("Password", "密码"), secret_in, true));
                }
            }
        }

        if let Some(code) = form_error {
            form = form.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("danger"))
                    .child(safe_error_text(code, t)),
            );
        }

        form.child(
            row()
                .justify_end()
                .gap(px(8.))
                .child(ghost_btn(
                    t,
                    "btn-ssh-cred-cancel",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, window, cx| {
                        if let Some(ent) = &this.live_ssh.cred_secret_input {
                            ent.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        }
                        this.live_ssh.cred_draft = None;
                        this.live_ssh.form_error = None;
                        cx.notify();
                    },
                ))
                .child(primary_btn(
                    t,
                    "btn-ssh-cred-save",
                    if draft.confirming {
                        t.tr("Confirm save", "确认保存")
                    } else {
                        t.tr("Save credential", "保存凭据")
                    },
                    None,
                    cx,
                    |this, window, cx| this.submit_ssh_cred_form(window, cx),
                )),
        )
    }
}
