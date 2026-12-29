//! Managed SSH servers and local login dialogs.
use gpui::{Context, Div, Entity, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use gpui_component::input::{Input, InputState};

use super::{
    DeleteTarget, DraftProbePhase, ImportBatch, ServerDraft, ServerFormMode, Snapshot,
    SshAgentProvider, SshAuthType, SshCredential, SshServer, SshSignIn, SshTier, safe_error_text,
};
use crate::{
    Workbench,
    settings::controls::{
        PillTone, danger_btn, ghost_btn, primary_btn, secondary_btn, segmented, status_pill,
    },
    ui::{Theme, col, row},
};

pub(super) fn field_input(t: Theme, label: &str, state: &Entity<InputState>, mono: bool) -> Div {
    labeled_input(t, label, state, mono, false)
}

pub(super) fn secret_input(t: Theme, label: &str, state: &Entity<InputState>, mono: bool) -> Div {
    labeled_input(t, label, state, mono, true)
}

fn labeled_input(
    t: Theme,
    label: &str,
    state: &Entity<InputState>,
    mono: bool,
    secret: bool,
) -> Div {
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
                        .when(secret, |input| input.mask_toggle())
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .px_0()
                        .py_0()
                        .w_full(),
                ),
        )
}

pub(super) fn auth_label(cred: &SshCredential, t: Theme) -> &'static str {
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
    pub(super) fn ssh_settings_modal(&self, cx: &mut Context<Self>) -> Option<Div> {
        use crate::{actions::Overlay, settings::SectionId};
        if self.overlay != Some(Overlay::Settings)
            || self.settings.section != SectionId::SshServers
            || self.settings.host_scope.is_some()
            || self.is_remote_workspace()
        {
            return None;
        }
        let t = self.theme;
        let state = &self.live_ssh;
        let snap = state.snapshot.as_ref()?;
        let mut body = col().gap(px(12.)).min_w_0();
        if let Some(qp) = &state.quick_password {
            let server = snap.servers.iter().find(|s| s.id == qp.server_id)?;
            body = body.child(self.render_quick_password_panel(t, snap, server, cx)?);
        } else if let Some(draft) = &state.cred_draft {
            body = body.child(self.render_cred_form(
                t,
                snap.encrypted_secrets,
                draft,
                state.form_error.as_deref(),
                cx,
            ));
        } else if state.add_tab().is_some() || state.server_draft.is_some() {
            if let Some(tab) = state.add_tab() {
                body = body.child(self.render_ssh_add_tabs(tab, snap, cx));
            }
            if let Some(batch) = &state.import_batch {
                body = body.child(self.render_import_panel(t, batch, cx));
            }
            if let Some(draft) = &state.server_draft {
                body = body.child(self.render_server_form(
                    t,
                    snap,
                    draft,
                    state.form_error.as_deref(),
                    cx,
                ));
            }
        } else {
            return None;
        }
        if let Some((false, code)) = &state.notice {
            body = body.child(
                div()
                    .text_color(t.c("danger"))
                    .text_size(px(t.ui - 1.))
                    .child(safe_error_text(code, t)),
            );
        }
        let width = if state.quick_password.is_some() {
            420.
        } else if state.import_batch.is_some() {
            640.
        } else {
            520.
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.c("scrim"))
                .p(px(24.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .max_w(px(width * t.ui / 13.))
                        .max_h(gpui::relative(1.))
                        .rounded(px(14.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .shadow_lg()
                        .overflow_hidden()
                        .child(
                            div()
                                .id("ssh-settings-dialog-body")
                                .max_h(gpui::relative(1.))
                                .overflow_y_scroll()
                                .p(px(16.))
                                .child(body),
                        ),
                ),
        )
    }

    fn render_server_row(
        &self,
        t: Theme,
        idx: usize,
        srv: &SshServer,
        confirm: Option<&DeleteTarget>,
        cx: &mut Context<Self>,
    ) -> Div {
        let confirming = matches!(confirm, Some(DeleteTarget::Server(id)) if id == &srv.id);
        let tier_is_prod = srv.tier == Some(SshTier::Production);
        let auth_tag = self
            .live_ssh
            .snapshot
            .as_ref()
            .and_then(|snap| details::auth_summary(t, srv, snap));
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
        let checking = self.live_ssh.checking_ids.contains(&srv.id);
        let status_badge = if checking {
            (PillTone::Neutral, t.setting("sshServers.status.checking"))
        } else {
            match srv.effective_status() {
                "ready" => (PillTone::Success, t.setting("sshServers.status.ready")),
                "signin_failed" => (
                    PillTone::Warning,
                    srv.login_issue()
                        .map(|issue| issue.status(t))
                        .unwrap_or_else(|| t.setting("sshServers.status.signinFailed")),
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
            }
        };
        let srv_clone = srv.clone();
        let srv_edit_diag = srv.clone();
        let del_id = srv.id.clone();
        let probe_id = srv.id.clone();
        let select_id = srv.id.clone();
        let quick_pw_id = srv.id.clone();
        let show_select = self.live_ssh.select_mode || !self.live_ssh.selected_ids.is_empty();
        let is_selected = self.live_ssh.selected_ids.contains(&srv.id);
        let display_name = srv.display_name().to_owned();
        let show_alias_sub = srv
            .name
            .as_deref()
            .map(str::trim)
            .is_some_and(|n| !n.is_empty() && n != srv.alias);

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
                .when(self.live.is_some(), |el| {
                    el.child(
                        ghost_btn(
                            t,
                            ("btn-ssh-check-srv", idx),
                            if checking {
                                t.setting("sshServers.status.checking")
                            } else {
                                t.setting("sshServers.actions.check")
                            },
                            cx,
                            move |this, _, cx| {
                                this.probe_ssh_servers(vec![probe_id.clone()], true, cx)
                            },
                        )
                        .when(checking, |btn| btn.opacity(0.5).cursor_default()),
                    )
                })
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
                        this.live_ssh.confirm = Some(DeleteTarget::Server(del_id.clone()));
                        cx.notify();
                    },
                ))
        };

        let show_diag =
            !checking && matches!(srv.effective_status(), "signin_failed" | "unreachable");
        let diag_message = if show_diag {
            if let Some(issue) = srv.login_issue() {
                Some(issue.message(t, srv))
            } else if srv.effective_status() == "signin_failed" {
                let text = match srv.error_code.as_deref().or(srv.auth_reason.as_deref()) {
                    Some("password_required" | "needs_password")
                        if srv.sign_in == SshSignIn::SshConfig =>
                    {
                        t.setting("sshServers.fix.signinNeedsPassword")
                            .replace("{{alias}}", &display_name)
                    }
                    Some("too_many_failures") => t
                        .setting("sshServers.fix.signinTooManyFailures")
                        .replace("{{alias}}", &display_name),
                    _ if srv.sign_in == SshSignIn::Credential && srv.credential_id.is_none() => t
                        .setting("sshServers.fix.signinNoCredential")
                        .replace("{{alias}}", &display_name),
                    _ if srv.sign_in == SshSignIn::Credential => t
                        .setting("sshServers.fix.signinCredentialFailed")
                        .to_owned(),
                    _ => t
                        .setting("sshServers.fix.signinConfigFailed")
                        .replace("{{alias}}", &display_name),
                };
                Some(text)
            } else {
                Some(
                    srv.last_error
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or_else(|| srv.unreachable_cause.as_deref().filter(|s| !s.is_empty()))
                        .or_else(|| srv.error_code.as_deref().filter(|s| !s.is_empty()))
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            t.setting("sshServers.addDialog.unreachableTitle")
                                .replace("{{host}}", &srv.host)
                                .replace("{{port}}", &srv.port.to_string())
                        }),
                )
            }
        } else {
            None
        };
        let raw_err = srv.last_error.as_deref().filter(|s| !s.is_empty());
        let expanded = self.live_ssh.expanded_errors.contains(&srv.id);
        let toggle_err_id = srv.id.clone();
        let recheck_id = srv.id.clone();
        let can_change_pw = self.live.is_some()
            && srv.sign_in == SshSignIn::Credential
            && srv.login_issue().is_none()
            && srv.effective_status() == "signin_failed"
            && self
                .live_ssh
                .snapshot
                .as_ref()
                .is_some_and(|s| s.encrypted_secrets);
        col()
            .px(px(12.))
            .py(px(8.))
            .gap(px(6.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c(if is_selected {
                "accent"
            } else {
                "border-subtle"
            }))
            .child(
                row()
                    .gap(px(10.))
                    .justify_between()
                    .when(show_select, |el| {
                        el.child(secondary_btn(
                            t,
                            ("btn-ssh-row-select", idx),
                            if is_selected { "✓" } else { " " },
                            None,
                            cx,
                            move |this, _, cx| {
                                if !this.live_ssh.selected_ids.remove(&select_id) {
                                    this.live_ssh.selected_ids.insert(select_id.clone());
                                }
                                cx.notify();
                            },
                        ))
                    })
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
                                            .child(SharedString::from(display_name)),
                                    )
                                    .when(show_alias_sub, |el| {
                                        el.child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(t.ui - 2.))
                                                .text_color(t.c("shell-muted"))
                                                .child(SharedString::from(srv.alias.clone())),
                                        )
                                    })
                                    .when(tier_is_prod, |el| {
                                        el.child(status_pill(
                                            t,
                                            PillTone::Warning,
                                            t.setting("sshServers.badges.production"),
                                        ))
                                    })
                                    .child(status_pill(t, status_badge.0, status_badge.1)),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(match auth_tag {
                                        Some(login) => format!("{addr} · {login}"),
                                        None => addr,
                                    })),
                            ),
                    )
                    .child(actions),
            )
            .when_some(diag_message, |el, msg| {
                el.child(
                    col()
                        .gap(px(4.))
                        .pt(px(4.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .flex_wrap()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("settings-warn-ink"))
                                        .child(SharedString::from(msg)),
                                )
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .when(raw_err.is_some(), |r| {
                                            r.child(ghost_btn(
                                                t,
                                                ("btn-ssh-err-toggle", idx),
                                                if expanded {
                                                    t.tr("Hide details", "收起详情")
                                                } else {
                                                    t.tr("Details", "详情")
                                                },
                                                cx,
                                                move |this, _, cx| {
                                                    if !this
                                                        .live_ssh
                                                        .expanded_errors
                                                        .remove(&toggle_err_id)
                                                    {
                                                        this.live_ssh
                                                            .expanded_errors
                                                            .insert(toggle_err_id.clone());
                                                    }
                                                    cx.notify();
                                                },
                                            ))
                                        })
                                        .when(can_change_pw, |r| {
                                            r.child(secondary_btn(
                                                t,
                                                ("btn-ssh-quick-pw", idx),
                                                t.setting("sshServers.fix.changePassword"),
                                                None,
                                                cx,
                                                move |this, window, cx| {
                                                    this.open_ssh_quick_password(
                                                        quick_pw_id.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                },
                                            ))
                                        })
                                        .when(
                                            self.live.is_some()
                                                && !can_change_pw
                                                && srv.effective_status() == "signin_failed",
                                            |r| {
                                                r.child(ghost_btn(
                                                    t,
                                                    ("btn-ssh-change-signin", idx),
                                                    t.setting("sshServers.fix.changeSignIn"),
                                                    cx,
                                                    move |this, window, cx| {
                                                        this.open_ssh_server_form(
                                                            Some(&srv_edit_diag),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                ))
                                            },
                                        )
                                        .when(self.live.is_some(), |r| {
                                            r.child(secondary_btn(
                                                t,
                                                ("btn-ssh-recheck-srv", idx),
                                                t.setting("sshServers.fix.checkAgain"),
                                                None,
                                                cx,
                                                move |this, _, cx| {
                                                    this.probe_ssh_servers(
                                                        vec![recheck_id.clone()],
                                                        true,
                                                        cx,
                                                    )
                                                },
                                            ))
                                        }),
                                ),
                        )
                        .when(expanded, |col_el| {
                            col_el.when_some(raw_err, |inner, detail| {
                                inner.child(
                                    div()
                                        .p(px(6.))
                                        .rounded(px(6.))
                                        .bg(t.c("bg-app"))
                                        .font_family("JetBrains Mono")
                                        .text_size(px(t.ui - 2.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(SharedString::from(detail.to_owned())),
                                )
                            })
                        }),
                )
            })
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
                                if let Some(b) = this.live_ssh.import_batch.as_mut()
                                    && !b.selected.remove(&alias)
                                {
                                    b.selected.insert(alias.clone());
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
                }
                cx.notify();
            },
        );
        let can_import = !batch.selected.is_empty() && !self.live_ssh.busy();
        let import_btn = primary_btn(
            t,
            "btn-ssh-import-confirm",
            &format!(
                "{} ({})",
                t.tr("Import selected", "导入所选"),
                batch.selected.len()
            ),
            None,
            cx,
            |this, _, cx| this.import_ssh_config(cx),
        )
        .when(!can_import, |el| el.opacity(0.5).cursor_default());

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
        cx: &mut Context<Self>,
    ) -> Div {
        let saved = match &draft.mode {
            ServerFormMode::Add => None,
            ServerFormMode::Edit(id) => snap.servers.iter().find(|s| &s.id == id),
        };
        let is_add = draft.mode == ServerFormMode::Add;
        let mut form = col().gap(px(12.)).min_w_0();
        if let Some(saved) = saved {
            form = form
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(t.ui + 1.))
                        .text_color(t.c("shell-ink"))
                        .child(
                            t.setting("sshServers.editDialog.title")
                                .replace("{{name}}", saved.display_name()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(details::subtitle(t, saved)),
                );
        }
        let mut valid = is_add || saved.is_some();
        let hint = |text: String, error: bool| {
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c(if error { "danger" } else { "shell-muted" }))
                .child(text)
        };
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
        } else if let (Some(host), Some(port), Some(user)) = (
            &self.live_ssh.host_input,
            &self.live_ssh.port_input,
            &self.live_ssh.user_input,
        ) {
            use super::address;
            let h = host.read(cx).value();
            let u = user.read(cx).value();
            let p = port.read(cx).value();
            let port_num = if p.trim().is_empty() && is_add {
                Some(22)
            } else {
                address::parse_port(p.trim())
            };
            let host_valid = address::valid_host(h.trim());
            let user_valid = address::valid_label(u.trim(), false);
            let duplicate = port_num.and_then(|n| draft.duplicate(snap, h.trim(), n, u.trim()));
            valid &= host_valid && user_valid && port_num.is_some() && duplicate.is_none();
            form = form.child(
                row()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(field_input(
                        t,
                        t.setting("sshServers.addDialog.address"),
                        host,
                        true,
                    )))
                    .child(div().w(px(84.)).child(field_input(
                        t,
                        t.setting("sshServers.addDialog.port"),
                        port,
                        true,
                    ))),
            );
            if address::has_scheme(&h) {
                form = form.child(hint(
                    t.setting("sshServers.addDialog.schemeAddress").into(),
                    true,
                ));
            } else if !host_valid && !h.trim().is_empty() && self.live_ssh.host_touched {
                form = form.child(hint(
                    t.setting("sshServers.addDialog.invalidAddress").into(),
                    true,
                ));
            } else if port_num.is_none() {
                form = form.child(hint(
                    t.setting("sshServers.addDialog.portError").into(),
                    true,
                ));
            } else if let Some(dup) = duplicate {
                form = form.child(hint(
                    t.setting("sshServers.addDialog.duplicate")
                        .replace("{{name}}", dup.display_name()),
                    true,
                ));
            } else if is_add {
                form = form.child(hint(
                    match &self.live_ssh.split_note {
                        Some(src) => t
                            .setting("sshServers.addDialog.split")
                            .replace("{{source}}", src),
                        None => t.setting("sshServers.addDialog.addressHint").into(),
                    },
                    false,
                ));
            }
            form = form.child(field_input(
                t,
                t.setting("sshServers.addDialog.username"),
                user,
                true,
            ));
            if !user_valid && !u.is_empty() {
                form = form.child(hint(safe_error_text("invalid_username", t).into(), true));
            }
        }
        form = form.child(self.render_inline_login_section(t, snap, draft, cx));
        if let Some(name) = &self.live_ssh.name_input {
            let label = format!(
                "{} · {}",
                t.setting("sshServers.addDialog.name"),
                t.setting("sshServers.addDialog.optional")
            );
            form = form.child(field_input(t, &label, name, false));
            if let Some(taken) = draft.name_conflict(snap, &name.read(cx).value()) {
                valid = false;
                form = form.child(hint(
                    t.setting("sshServers.addDialog.nameTaken")
                        .replace("{{name}}", taken.display_name()),
                    true,
                ));
            } else {
                form = form.child(hint(
                    t.setting(if draft.from_config {
                        "sshServers.editDialog.nameConfigHint"
                    } else {
                        "sshServers.addDialog.nameHint"
                    })
                    .into(),
                    false,
                ));
            }
        }
        let expanded = self.live_ssh.more_open;
        form = form.child(
            row()
                .gap(px(8.))
                .flex_wrap()
                .child(ghost_btn(
                    t,
                    "ssh-more-options",
                    t.setting("sshServers.more.title"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.more_open = !this.live_ssh.more_open;
                        this.settings.open_menu = None;
                        cx.notify();
                    },
                ))
                .child(hint(t.setting("sshServers.more.summary").into(), false)),
        );
        if expanded {
            form = form
                .child(self.server_jump_field(snap, draft, cx))
                .child(self.server_group_field(cx));
            if let Some(note) = &self.live_ssh.note_input {
                form = form.child(field_input(
                    t,
                    t.setting("sshServers.fields.note"),
                    note,
                    false,
                ));
            }
            let production = draft.tier == SshTier::Production;
            form = form.child(
                row()
                    .gap(px(8.))
                    .justify_between()
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_color(t.c("shell-ink"))
                                    .text_size(px(t.ui))
                                    .child(t.setting("sshServers.more.production")),
                            )
                            .child(hint(
                                t.setting("sshServers.more.productionHint").into(),
                                false,
                            )),
                    )
                    .child(crate::settings::controls::switch_btn(
                        t,
                        "ssh-srv-production",
                        production,
                        self.live_ssh.busy(),
                        cx,
                        move |this, _, cx| {
                            if let Some(d) = &mut this.live_ssh.server_draft {
                                d.tier = if production {
                                    SshTier::Standard
                                } else {
                                    SshTier::Production
                                };
                            }
                            cx.notify();
                        },
                    )),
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
        if let Some(probe) = &self.live_ssh.draft_probe {
            form = form.child(match &probe.phase {
                DraftProbePhase::Connecting => row()
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(t.setting("sshServers.addDialog.connecting")),
                    )
                    .child(ghost_btn(
                        t,
                        "btn-ssh-draft-cancel",
                        t.setting("sshServers.actions.cancel"),
                        cx,
                        |this, _, cx| this.cancel_ssh_draft_probe(cx),
                    )),
                DraftProbePhase::HostKey {
                    algorithm,
                    fingerprint,
                } => {
                    let algo = algorithm.clone();
                    let fp = fingerprint.clone();
                    col()
                        .p(px(10.))
                        .gap(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("settings-warn-bg"))
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(t.setting("sshServers.addDialog.firstTitle")),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-ink"))
                                .child(t.setting("sshServers.addDialog.firstBody")),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(format!("{algorithm} {fingerprint}"))),
                        )
                        .child(
                            row()
                                .gap(px(8.))
                                .flex_wrap()
                                .child(primary_btn(
                                    t,
                                    "btn-ssh-draft-trust",
                                    t.setting("sshServers.addDialog.trust"),
                                    None,
                                    cx,
                                    move |this, _, cx| {
                                        this.probe_ssh_draft(Some((algo.clone(), fp.clone())), cx)
                                    },
                                ))
                                .child(ghost_btn(
                                    t,
                                    "btn-ssh-draft-hostkey-cancel",
                                    t.setting("sshServers.actions.cancel"),
                                    cx,
                                    |this, _, cx| this.cancel_ssh_draft_probe(cx),
                                )),
                        )
                }
                DraftProbePhase::Mismatch {
                    expected,
                    received,
                    algorithm,
                } => col()
                    .p(px(10.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("danger"))
                            .child(t.setting("sshServers.addDialog.mismatchTitle")),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(format!(
                                "{} {}\n{} {} {}",
                                t.setting("sshServers.fingerprint.expected"),
                                expected.as_deref().unwrap_or("—"),
                                t.setting("sshServers.fingerprint.received"),
                                algorithm.as_deref().unwrap_or(""),
                                received.as_deref().unwrap_or("—"),
                            ))),
                    )
                    .child(row().child(ghost_btn(
                        t,
                        "btn-ssh-draft-mismatch-cancel",
                        t.setting("sshServers.actions.cancel"),
                        cx,
                        |this, _, cx| this.cancel_ssh_draft_probe(cx),
                    ))),
                DraftProbePhase::Problem {
                    auth_failed,
                    message,
                    ..
                } => col()
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c(if *auth_failed {
                                "danger"
                            } else {
                                "settings-warn-ink"
                            }))
                            .child(SharedString::from(message.clone())),
                    ),
            });
        }
        if let Some(code) = form_error {
            form = form.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("danger"))
                    .child(safe_error_text(code, t)),
            );
        }

        let busy = self.live_ssh.busy();
        let phase = self.live_ssh.draft_probe.as_ref().map(|p| &p.phase);
        if matches!(
            phase,
            Some(
                DraftProbePhase::HostKey { .. }
                    | DraftProbePhase::Mismatch { .. }
                    | DraftProbePhase::Connecting
            )
        ) {
            return form;
        }
        let can_save = valid
            && !busy
            && (!is_add
                || self
                    .live_ssh
                    .inline_login
                    .as_ref()
                    .is_some_and(|login| login.can_probe(draft, cx)));
        let can_add_anyway = can_save
            && matches!(
                phase,
                Some(DraftProbePhase::Problem {
                    unreachable: true,
                    ..
                })
            );
        let mut footer = row().flex_wrap().justify_end().gap(px(8.));
        if is_add {
            footer = footer.child(ghost_btn(
                t,
                "ssh-paste-list",
                t.setting("sshServers.addDialog.pasteLink"),
                cx,
                |this, window, cx| {
                    this.ssh_add_tab(super::batch::AddTab::Csv, window, cx);
                },
            ));
        }
        footer = footer.child(
            ghost_btn(
                t,
                "btn-ssh-srv-cancel",
                t.setting("sshServers.actions.cancel"),
                cx,
                |this, _, cx| {
                    if !this.live_ssh.busy() {
                        this.cancel_ssh_draft_probe(cx);
                        this.live_ssh.close_add();
                        this.settings.open_menu = None;
                        cx.notify();
                    }
                },
            )
            .when(busy, |el| el.opacity(0.5).cursor_default()),
        );
        if can_add_anyway {
            footer = footer.child(secondary_btn(
                t,
                "btn-ssh-draft-add-anyway",
                t.setting("sshServers.addDialog.addAnyway"),
                None,
                cx,
                |this, _, cx| {
                    if matches!(
                        this.live_ssh.draft_probe.as_ref().map(|p| &p.phase),
                        Some(DraftProbePhase::Problem {
                            unreachable: true,
                            ..
                        })
                    ) {
                        this.submit_ssh_server_form_with_trust(None, cx);
                    }
                },
            ));
        }
        let label = if busy && is_add {
            t.setting("sshServers.addDialog.saving")
        } else if is_add && phase.is_some() {
            t.setting("sshServers.addDialog.tryAgain")
        } else if is_add {
            t.setting("sshServers.addDialog.connect")
        } else {
            t.setting("sshServers.editDialog.saveAndCheck")
        };
        form.child(
            footer.child(
                primary_btn(
                    t,
                    "btn-ssh-srv-save",
                    label,
                    None,
                    cx,
                    move |this, _, cx| {
                        if can_save {
                            this.submit_ssh_server_form(cx);
                        }
                    },
                )
                .when(!can_save, |el| el.opacity(0.5).cursor_default()),
            ),
        )
    }

    fn render_cred_row(
        &self,
        t: Theme,
        idx: usize,
        cred: &SshCredential,
        confirm: Option<&DeleteTarget>,
        cx: &mut Context<Self>,
    ) -> Div {
        let confirming = matches!(confirm, Some(DeleteTarget::Credential(id)) if id == &cred.id);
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
                        this.live_ssh.confirm = Some(DeleteTarget::Credential(cred_id.clone()));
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
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(cred.origin(t)),
                    )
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
