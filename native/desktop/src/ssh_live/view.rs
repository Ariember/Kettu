//! GPUI view for Managed SSH Servers embedded in Settings › Developer tools.
use gpui::{
    Context, Div, Entity, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use super::{
    ConfirmAction, ImportBatch, ServerDraft, ServerFormMode, Snapshot, SshAgentProvider,
    SshAuthType, SshCredential, SshServer, SshSignIn, SshTier, safe_error_text,
};
use crate::{
    Workbench,
    settings::controls::{
        PillTone, danger_btn, ghost_btn, primary_btn, secondary_btn, segmented, status_pill,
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
    t.setting(match cred.auth_type {
        SshAuthType::SshAgent => "sshServers.credentials.types.ssh_agent",
        SshAuthType::KeyFile => "sshServers.credentials.types.key_file",
        SshAuthType::ManagedKey => "sshServers.credentials.types.managed_key",
        SshAuthType::ManagedPassword => "sshServers.credentials.types.managed_password",
    })
}

mod batch;
mod credentials;
mod details;
mod keys;
mod sections;
mod server_fields;
mod status;

impl Workbench {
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
        let auth_tag = self
            .live_ssh
            .snapshot
            .as_ref()
            .and_then(|snap| details::auth_summary(t, srv, &snap.credentials));
        let jump = srv
            .jump_server_id
            .as_ref()
            .and_then(|id| {
                self.live_ssh
                    .snapshot
                    .as_ref()?
                    .servers
                    .iter()
                    .find(|entry| &entry.id == id)
            })
            .map(|entry| entry.alias.as_str())
            .or(srv.proxy_jump.as_deref());
        let mut addr = details::address(srv);
        if let Some(jump) = jump.filter(|j| !j.is_empty()) {
            addr.push_str(" · ");
            addr.push_str(&t.setting("sshServers.row.via").replace("{{jump}}", jump));
        }
        let status_badge = match srv.effective_status() {
            "ready" => (PillTone::Success, t.setting("sshServers.status.ready")),
            "signin_failed" => (
                PillTone::Warning,
                t.setting("sshServers.status.signinFailed"),
            ),
            "new_host_key" => (PillTone::Warning, t.setting("sshServers.status.newHostKey")),
            "host_key_changed" => (
                PillTone::Warning,
                t.setting("sshServers.status.hostKeyChanged"),
            ),
            "git_only" => (PillTone::Neutral, t.setting("sshServers.status.gitOnly")),
            "unreachable" => (
                PillTone::Warning,
                t.setting("sshServers.status.unreachable"),
            ),
            _ => (PillTone::Neutral, t.setting("sshServers.status.unchecked")),
        };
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
                            .when(tier_is_prod, |el| {
                                el.child(status_pill(
                                    t,
                                    PillTone::Warning,
                                    t.setting("sshServers.badges.production"),
                                ))
                            })
                            .when_some(auth_tag.as_deref(), |el, label| {
                                el.child(status_pill(t, PillTone::Accent, label))
                            })
                            .child(status_pill(t, status_badge.0, status_badge.1)),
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
                            this.live_ssh.close_add();
                            cx.notify();
                        },
                    )),
            );

        if batch.candidates.is_empty() {
            return box_el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.dialog.discoverEmpty")),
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

        box_el = box_el.child(self.server_group_field(cx));
        if let Some(code) = self.live_ssh.form_error.as_deref() {
            box_el = box_el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(safe_error_text(code, t)),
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
        let saved = match &draft.mode {
            ServerFormMode::Add => None,
            ServerFormMode::Edit(id) => snap.servers.iter().find(|s| &s.id == id),
        };
        let title = saved.map_or_else(
            || t.setting("sshServers.add.tabs.manual").to_owned(),
            |saved| {
                t.setting("sshServers.edit.title")
                    .replace("{{alias}}", &saved.alias)
            },
        );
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
            )
            .when_some(saved, |el, server| {
                el.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(details::subtitle(t, server)),
                )
            });

        if draft.from_config {
            if let Some(saved) = saved {
                let id = saved.id.clone();
                let revision = snap.revision;
                form = form.child(
                    col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-ink"))
                                .child(format!(
                                    "{} · {}",
                                    t.setting("sshServers.edit.address"),
                                    details::address(saved)
                                )),
                        )
                        .child(
                            div()
                                .text_color(t.c("shell-muted"))
                                .text_size(px(t.ui - 1.))
                                .child(t.setting("sshServers.edit.addressConfigHint")),
                        )
                        .when(self.local_ssh_available(), |el| {
                            el.child(row().child(secondary_btn(
                                t,
                                "ssh-open-config",
                                t.setting("sshServers.edit.openConfig"),
                                None,
                                cx,
                                move |this, _, cx| this.open_saved_ssh_config(&id, revision, cx),
                            )))
                        }),
                );
            }
        } else if let (Some(alias), Some(host), Some(port), Some(user)) = (
            &self.live_ssh.alias_input,
            &self.live_ssh.host_input,
            &self.live_ssh.port_input,
            &self.live_ssh.user_input,
        ) {
            form = form
                .child(field_input(
                    t,
                    t.setting("sshServers.fields.alias"),
                    alias,
                    true,
                ))
                .child(field_input(
                    t,
                    t.setting("sshServers.fields.host"),
                    host,
                    true,
                ))
                .child(
                    row()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(field_input(
                            t,
                            t.setting("sshServers.fields.username"),
                            user,
                            true,
                        )))
                        .child(div().w(px(96.)).child(field_input(
                            t,
                            t.setting("sshServers.fields.port"),
                            port,
                            true,
                        ))),
                )
                .child(self.server_jump_field(snap, draft, cx));
        }
        form = form.child(self.server_group_field(cx));
        if let Some(note) = &self.live_ssh.note_input {
            form = form.child(field_input(
                t,
                t.setting("sshServers.fields.note"),
                note,
                false,
            ));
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

        form = form.child(self.server_credential_field(snap, draft, cx));
        if draft.tier == SshTier::Production {
            form = form.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.setting("sshServers.edit.productionHint")),
            );
        }

        if let Some(server) = saved {
            form = form.child(details::host_key(
                t,
                server,
                self.settings.code_family(),
                cx,
            ));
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
        let (used, encrypted) = self.live_ssh.snapshot.as_ref().map_or((0, false), |snap| {
            (
                snap.servers
                    .iter()
                    .filter(|server| server.credential_id.as_ref() == Some(&cred.id))
                    .count(),
                snap.encrypted_secrets,
            )
        });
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
            let editing = cred.clone();
            row()
                .gap(px(5.))
                .child(ghost_btn(
                    t,
                    ("btn-ssh-cedit", idx),
                    t.setting("sshServers.credentials.rotate"),
                    cx,
                    move |this, window, cx| {
                        this.open_ssh_cred_form(Some(editing.clone()), window, cx)
                    },
                ))
                .child(danger_btn(
                    t,
                    ("btn-ssh-cdel", idx),
                    t.tr("Delete", "删除"),
                    false,
                    cx,
                    move |this, _, cx| {
                        this.live_ssh.confirm =
                            Some(ConfirmAction::DeleteCredential(cred_id.clone()));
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
                    .child(status_pill(
                        t,
                        PillTone::Neutral,
                        details::credential_badge(t, cred, encrypted),
                    ))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(if cred.auth_type == SshAuthType::ManagedPassword {
                                t.setting("sshServers.credentials.passwordMasked")
                            } else {
                                auth_label(cred, t)
                            }),
                    )
                    .when_some(cred.key_algorithm.as_deref(), |el, algo| {
                        el.child(status_pill(t, PillTone::Accent, algo))
                    })
                    .when(used > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(details::used_by(t, used)),
                        )
                    }),
            )
            .child(actions)
    }
}
