use super::{field_input, safe_error_text};
use crate::{
    Workbench,
    settings::controls::{
        PillTone, ghost_btn, primary_btn, secondary_btn, segmented_when, status_pill,
    },
    ssh_live::{AgentKeysState, SshAgentProvider, SshAuthType, credentials::CredentialDraft},
    ui::{Theme, col, row},
};
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{Disableable as _, checkbox::Checkbox};

fn hint(t: Theme, label: &'static str) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(t.c("shell-muted"))
        .child(label)
}

impl Workbench {
    pub(super) fn render_cred_form(
        &self,
        t: Theme,
        encrypted: bool,
        draft: &CredentialDraft,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        use SshAuthType::*;
        let busy = self.live_ssh.busy();
        let provider = draft.agent_preset;
        let mut form = col()
            .p(px(14.))
            .gap(px(10.))
            .min_w_0()
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                div()
                    .text_size(px(t.ui + 1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(if draft.editing.is_some() {
                        t.setting("sshServers.credentials.editTitle")
                    } else {
                        t.setting("sshServers.credentials.addTitle")
                    }),
            )
            .child(hint(t, t.setting("sshServers.credentials.dialogDesc")))
            .child(field_input(
                t,
                t.setting("sshServers.credentials.nameLabel"),
                &draft.name,
                false,
            ));
        if let Some(cred) = draft.retaining() {
            form = form.child(cred.login_details(t, self.settings.code_family(), cx));
        }
        let options = [
            (
                ManagedKey,
                t.setting("sshServers.credentials.types.managed_key"),
            ),
            (
                ManagedPassword,
                t.setting("sshServers.credentials.types.managed_password"),
            ),
            (KeyFile, t.setting("sshServers.credentials.types.key_file")),
            (
                SshAgent,
                t.setting("sshServers.credentials.types.ssh_agent"),
            ),
        ];
        let columns = if self.settings.body_width < 400. * t.ui / 13. {
            2
        } else {
            4
        };
        let mut picker = row().flex_wrap().gap(px(5.));
        for (index, items) in options.chunks(columns).enumerate() {
            picker = picker.child(segmented_when(
                t,
                if index == 0 {
                    "seg-ssh-cred-kind"
                } else {
                    "seg-ssh-cred-kind-more"
                },
                draft.kind,
                items,
                |kind| !busy && (encrypted || matches!(kind, SshAgent | KeyFile)),
                cx,
                move |this, kind, window, cx| {
                    this.switch_ssh_credential_kind(kind, provider, window, cx)
                },
            ));
        }
        form = form.child(picker);
        match draft.kind {
            SshAgent => form = form.child(self.credential_agent_fields(t, draft, cx)),
            ManagedPassword => {
                form = form.child(super::secret_input(
                    t,
                    t.setting("sshServers.credentials.passwordLabel"),
                    &draft.secret,
                    true,
                ))
            }
            ManagedKey | KeyFile => {
                form = form.child(self.credential_key_fields(t, draft, encrypted, cx))
            }
        }
        if let Some(code) = error {
            form = form.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(safe_error_text(code, t)),
            );
        }
        form.child(
            row()
                .flex_wrap()
                .justify_end()
                .gap(px(8.))
                .child(ghost_btn(
                    t,
                    "btn-ssh-cred-cancel",
                    t.setting("sshServers.actions.cancel"),
                    cx,
                    |this, _, cx| {
                        this.live_ssh.close_credential_form();
                        cx.notify();
                    },
                ))
                .child(
                    primary_btn(
                        t,
                        "btn-ssh-cred-save",
                        t.setting("sshServers.actions.save"),
                        None,
                        cx,
                        |this, window, cx| this.submit_ssh_cred_form(window, cx),
                    )
                    .when(busy, |el| el.opacity(0.5).cursor_default()),
                ),
        )
    }

    fn credential_agent_fields(
        &self,
        t: Theme,
        draft: &CredentialDraft,
        cx: &mut Context<Self>,
    ) -> Div {
        use SshAgentProvider::*;
        let busy = self.live_ssh.busy();
        let mut body = col()
            .gap(px(8.))
            .min_w_0()
            .child(hint(
                t,
                t.setting("sshServers.credentials.agentProviderLabel"),
            ))
            .child(row().child(segmented_when(
                t,
                "seg-ssh-agent-preset",
                draft.agent_preset,
                &[
                    (
                        System,
                        t.setting("sshServers.credentials.agentProviders.system"),
                    ),
                    (
                        OnePassword,
                        t.setting("sshServers.credentials.agentProviders.1password"),
                    ),
                    (
                        Custom,
                        t.setting("sshServers.credentials.agentProviders.custom"),
                    ),
                ],
                |_| !busy,
                cx,
                |this, preset, window, cx| {
                    this.switch_ssh_credential_kind(SshAuthType::SshAgent, preset, window, cx)
                },
            )))
            .child(hint(
                t,
                match draft.agent_preset {
                    System => t.setting("sshServers.credentials.agentHintSystem"),
                    OnePassword => t.setting("sshServers.credentials.agentHint1Password"),
                    Custom => t.setting("sshServers.credentials.agentHintCustom"),
                },
            ));
        if draft.agent_preset != System {
            body = body.child(field_input(
                t,
                t.setting("sshServers.credentials.agentSocketPathLabel"),
                &draft.path,
                true,
            ));
            if draft.agent_preset == OnePassword
                && draft
                    .retaining()
                    .is_some_and(|e| e.has_agent_socket && e.agent_provider == Some(OnePassword))
                && draft.path.read(cx).value().trim().is_empty()
            {
                body = body.child(
                    Checkbox::new("ssh-cred-default-socket")
                        .label(t.setting("sshServers.credentials.agentDefaultEndpoint"))
                        .checked(draft.clear_socket)
                        .disabled(busy)
                        .on_change(cx.listener(|this, &checked, _, cx| {
                            if let Some(draft) = &mut this.live_ssh.cred_draft {
                                draft.clear_socket = checked;
                                cx.notify();
                            }
                        })),
                );
            }
        }
        let preset = draft.agent_preset;
        body = body.child(row().flex_wrap().gap(px(6.)).child(secondary_btn(
            t,
            "ssh-cred-agent-refresh",
            t.tr("Query agent keys", "读取 Agent 公钥"),
            Some("RefreshIcon"),
            cx,
            move |this, _, cx| {
                let custom_socket = this
                    .live_ssh
                    .cred_draft
                    .as_ref()
                    .map(|d| d.path.read(cx).value().trim().to_owned())
                    .filter(|s| !s.is_empty());
                this.list_ssh_agent_keys(preset, custom_socket, cx);
            },
        )));
        match self.live_ssh.agent_keys.as_ref() {
            Some(AgentKeysState::Loading) => {
                body = body.child(hint(t, t.setting("sshServers.login.agentLooking")));
            }
            Some(AgentKeysState::Unavailable(_)) => {
                body = body.child(hint(t, t.setting("sshServers.login.agentUnavailable")));
            }
            Some(AgentKeysState::Ok(keys)) if keys.is_empty() => {
                body = body.child(hint(t, t.setting("sshServers.login.agentEmpty")));
            }
            Some(AgentKeysState::Ok(keys)) => {
                let mut key_row = row().flex_wrap().gap(px(6.));
                for (idx, key) in keys.iter().take(8).enumerate() {
                    let fp = key.fingerprint.clone();
                    let label = if key.comment.is_empty() {
                        format!("{} · {}", key.algorithm, key.fingerprint)
                    } else {
                        format!("{} ({})", key.comment, key.algorithm)
                    };
                    key_row = key_row.child(secondary_btn(
                        t,
                        ("ssh-cred-agent-key", idx),
                        &label,
                        None,
                        cx,
                        move |this, window, cx| {
                            if let Some(draft) = &mut this.live_ssh.cred_draft {
                                draft.clear_filter = false;
                                draft
                                    .filter
                                    .update(cx, |s, cx| s.set_value(fp.clone(), window, cx));
                                cx.notify();
                            }
                        },
                    ));
                }
                body = body.child(
                    col()
                        .gap(px(4.))
                        .child(hint(
                            t,
                            t.tr(
                                "Click an agent key to pin this credential to it:",
                                "点击 Agent 中的公钥可直接限定此凭据：",
                            ),
                        ))
                        .child(key_row),
                );
            }
            None => {}
        }
        body = body.child(field_input(
            t,
            t.setting("sshServers.credentials.agentPublicKeyLabel"),
            &draft.filter,
            true,
        ));
        if draft.retaining().is_some_and(|e| e.has_agent_key_filter) {
            if draft.filter.read(cx).value().trim().is_empty() {
                body = body.child(
                    Checkbox::new("ssh-cred-clear-filter")
                        .label(t.tr("Remove the saved key filter", "移除已保存的公钥限定"))
                        .checked(draft.clear_filter)
                        .disabled(busy)
                        .on_change(cx.listener(|this, &checked, _, cx| {
                            if let Some(draft) = &mut this.live_ssh.cred_draft {
                                draft.clear_filter = checked;
                                cx.notify();
                            }
                        })),
                );
            }
        } else {
            body = body.child(hint(
                t,
                t.setting("sshServers.credentials.agentPublicKeyHint"),
            ));
        }
        body
    }

    fn credential_key_fields(
        &self,
        t: Theme,
        draft: &CredentialDraft,
        encrypted: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let managed = draft.kind == SshAuthType::ManagedKey;
        let busy = self.live_ssh.busy();
        let has_file = !draft.path.read(cx).value().trim().is_empty();
        let mut body = col().gap(px(8.)).min_w_0();
        if !managed {
            body = body.child(hint(
                t,
                t.setting("sshServers.credentials.localFileWarning"),
            ));
        }
        if draft.pasted.is_some() {
            body = body.child(hint(
                t,
                t.tr("Private key pasted · hidden", "已粘贴私钥 · 内容已隐藏"),
            ));
        } else {
            body = body.child(field_input(
                t,
                t.setting("sshServers.credentials.keyFilePathLabel"),
                &draft.path,
                true,
            ));
        }
        if self.live_ssh.key_files_loading {
            body = body.child(hint(t, t.setting("sshServers.login.lookingForKeys")));
        } else if let Some(files) = self.live_ssh.key_files.as_ref()
            && !files.is_empty()
        {
            let mut chips = row().flex_wrap().gap(px(6.));
            for (idx, file) in files.iter().take(8).enumerate() {
                let path = file.path.clone();
                let is_encrypted = file.encrypted;
                let mut label = file.display_path.clone();
                if let Some(algo) = file.algorithm.as_deref() {
                    label.push_str(" · ");
                    label.push_str(algo);
                }
                if file.encrypted {
                    label.push_str(if t.zh {
                        " · 有口令"
                    } else {
                        " · passphrase"
                    });
                }
                chips = chips.child(secondary_btn(
                    t,
                    ("ssh-cred-discovered-key", idx),
                    &label,
                    None,
                    cx,
                    move |this, window, cx| {
                        if let Some(draft) = &mut this.live_ssh.cred_draft {
                            draft.pasted = None;
                            draft.inspected = Some(is_encrypted);
                            draft
                                .path
                                .update(cx, |s, cx| s.set_value(path.clone(), window, cx));
                            this.live_ssh.form_error = None;
                            cx.notify();
                        }
                    },
                ));
            }
            body = body.child(
                col()
                    .gap(px(4.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(
                                        t.tr("Keys found in ~/.ssh:", "在 ~/.ssh 中发现的密钥："),
                                    )),
                            )
                            .child(status_pill(t, PillTone::Neutral, &files.len().to_string())),
                    )
                    .child(chips),
            );
        }
        body = body.child(
            row()
                .gap(px(6.))
                .flex_wrap()
                .child(secondary_btn(
                    t,
                    "ssh-cred-key-picker",
                    if managed {
                        t.setting("sshServers.credentials.importFile")
                    } else {
                        t.tr("Browse…", "浏览…")
                    },
                    None,
                    cx,
                    |this, window, cx| this.choose_ssh_key_file(window, cx),
                ))
                .child(ghost_btn(
                    t,
                    "ssh-cred-key-refresh",
                    t.tr("Scan ~/.ssh", "扫描 ~/.ssh"),
                    cx,
                    |this, _, cx| this.list_ssh_key_files(cx),
                ))
                .when(managed, |el| {
                    el.child(ghost_btn(
                        t,
                        "ssh-cred-key-paste",
                        t.tr("Paste private key", "粘贴私钥"),
                        cx,
                        |this, window, cx| this.paste_ssh_key(window, cx),
                    ))
                })
                .when(draft.pasted.is_some(), |el| {
                    el.child(ghost_btn(
                        t,
                        "ssh-cred-key-remove",
                        t.setting("sshServers.actions.remove"),
                        cx,
                        |this, _, cx| {
                            if let Some(draft) = &mut this.live_ssh.cred_draft {
                                draft.pasted = None;
                                cx.notify();
                            }
                        },
                    ))
                })
                .when(has_file, |el| {
                    el.child(ghost_btn(
                        t,
                        "ssh-cred-key-check",
                        t.setting("sshServers.actions.check"),
                        cx,
                        |this, _, cx| this.inspect_ssh_key_file(cx),
                    ))
                }),
        );
        if let Some(protected) = draft.inspected {
            body = body.child(hint(
                t,
                if protected {
                    t.tr(
                        "Valid key header · passphrase required",
                        "密钥文件头有效 · 需要口令",
                    )
                } else {
                    t.tr("Valid key header", "密钥文件头有效")
                },
            ));
        }
        if encrypted {
            body = body.child(super::secret_input(
                t,
                t.setting("sshServers.credentials.passphraseLabel"),
                &draft.secret,
                true,
            ));
            if !has_file
                && draft.pasted.is_none()
                && draft.secret.read(cx).value().is_empty()
                && draft.retaining().is_some_and(|e| e.has_passphrase)
            {
                body = body.child(
                    Checkbox::new("ssh-cred-clear-passphrase")
                        .label(t.tr("Remove saved passphrase", "移除已保存的口令"))
                        .checked(draft.clear_passphrase)
                        .disabled(busy)
                        .on_change(cx.listener(|this, &checked, _, cx| {
                            if let Some(draft) = &mut this.live_ssh.cred_draft {
                                draft.clear_passphrase = checked;
                                cx.notify();
                            }
                        })),
                );
            }
        }
        body
    }
}
