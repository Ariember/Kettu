use super::{field_input, safe_error_text};
use crate::{
    Workbench,
    settings::controls::{ghost_btn, primary_btn, secondary_btn, segmented_when},
    ssh_live::{SshAgentProvider, SshAuthType, credentials::CredentialDraft},
    ui::{Theme, col, row},
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px};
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
                form = form.child(field_input(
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
                        if draft.confirming {
                            t.tr("Confirm save", "确认保存")
                        } else {
                            t.setting("sshServers.actions.save")
                        },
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
                                draft.confirming = false;
                                cx.notify();
                            }
                        })),
                );
            }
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
                                draft.confirming = false;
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
                                draft.confirming = false;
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
            body = body.child(field_input(
                t,
                t.setting("sshServers.credentials.passphraseLabel"),
                &draft.secret,
                true,
            ));
            if !managed
                && !has_file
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
                                draft.confirming = false;
                                cx.notify();
                            }
                        })),
                );
            }
        }
        body
    }
}
