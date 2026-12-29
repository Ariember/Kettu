//! Inline SSH login fields inside Add/Edit Server forms and quick password change on failed rows.
//! Transient secrets live only in masked GPUI inputs and are dropped immediately on submit or close.
use gpui::{
    AppContext as _, Context, Div, Entity, Focusable, FontWeight, PathPromptOptions, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use super::{
    AgentKeysState, ServerDraft, Snapshot, SshAgentProvider, SshAuthType, SshCredential, SshServer,
    SshSignIn, safe_error_text,
};
use crate::{
    Workbench,
    settings::controls::{
        PillTone, ghost_btn, primary_btn, secondary_btn, segmented_when, status_pill,
    },
    ui::{Theme, col, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineLoginMode {
    SshConfig,
    Saved,
    Password,
    Key,
    SshAgent,
    SharedPasswordChange,
}

// Deliberately omit Debug and Serialize so transient secrets never enter logs.
pub(crate) struct InlineLoginDraft {
    pub(crate) mode: InlineLoginMode,
    pub(crate) password: Entity<InputState>,
    pub(crate) key_path: Entity<InputState>,
    pub(crate) passphrase: Entity<InputState>,
    pub(crate) pasted_key: Option<String>,
    pub(crate) key_encrypted: Option<bool>,
    pub(crate) agent_preset: SshAgentProvider,
    pub(crate) agent_socket: Entity<InputState>,
    pub(crate) agent_filter: Entity<InputState>,
    pub(crate) shared_cred_id: Option<String>,
    pub(crate) shared_others: Vec<String>,
    pub(crate) forking_shared: bool,
    _subscriptions: Vec<Subscription>,
}

pub(crate) struct QuickPasswordDraft {
    pub(crate) server_id: String,
    pub(crate) password: Entity<InputState>,
    pub(crate) error: Option<String>,
    _subscription: Subscription,
}

fn valid_pem_key(value: &str) -> bool {
    value.len() <= 64 * 1024
        && !value.contains('\0')
        && ["RSA", "EC", "DSA", "OPENSSH"].iter().any(|ty| {
            value.starts_with(&format!("-----BEGIN {ty} PRIVATE KEY-----"))
                && value.ends_with(&format!("-----END {ty} PRIVATE KEY-----"))
        })
}

fn valid_secret(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.contains(['\0', '\r', '\n'])
}

#[cfg(test)]
use super::address::split_address as parse_ssh_address;

fn default_cred_name(display_name: &str, mode: InlineLoginMode, t: Theme) -> String {
    let key = match mode {
        InlineLoginMode::Key => "sshServers.login.keyOf",
        InlineLoginMode::SshAgent => "sshServers.login.agentOf",
        _ => "sshServers.login.passwordOf",
    };
    t.setting(key)
        .replace("{{name}}", display_name.trim())
        .chars()
        .take(72)
        .collect()
}

fn agent_provider_str(preset: SshAgentProvider) -> &'static str {
    match preset {
        SshAgentProvider::System => "system",
        SshAgentProvider::OnePassword => "1password",
        SshAgentProvider::Custom => "custom",
    }
}

impl InlineLoginDraft {
    pub(super) fn composing(&self, cx: &Context<Workbench>) -> bool {
        [
            &self.password,
            &self.key_path,
            &self.passphrase,
            &self.agent_socket,
            &self.agent_filter,
        ]
        .into_iter()
        .any(|ent| ent.read(cx).is_composing())
    }

    pub(crate) fn is_composing(&self, window: &Window, cx: &Context<Workbench>) -> bool {
        [
            &self.password,
            &self.key_path,
            &self.passphrase,
            &self.agent_socket,
            &self.agent_filter,
        ]
        .into_iter()
        .any(|ent| ent.read(cx).focus_handle(cx).is_focused(window) && ent.read(cx).is_composing())
    }

    pub(crate) fn can_probe(&self, draft: &ServerDraft, cx: &Context<Workbench>) -> bool {
        match self.mode {
            InlineLoginMode::Saved => draft.credential_id.is_some(),
            InlineLoginMode::Password => !self.password.read(cx).value().is_empty(),
            InlineLoginMode::Key => {
                self.pasted_key.is_some()
                    || (!self.key_path.read(cx).value().trim().is_empty()
                        && (self.key_encrypted != Some(true)
                            || !self.passphrase.read(cx).value().is_empty()))
            }
            InlineLoginMode::SshAgent => {
                self.agent_preset != SshAgentProvider::Custom
                    || !self.agent_socket.read(cx).value().trim().is_empty()
            }
            InlineLoginMode::SshConfig | InlineLoginMode::SharedPasswordChange => false,
        }
    }

    pub(crate) fn build_probe_login(
        &self,
        draft: &ServerDraft,
        cx: &Context<Workbench>,
    ) -> Result<Value, &'static str> {
        match self.mode {
            InlineLoginMode::Saved => {
                let id = draft.credential_id.as_deref().ok_or("invalid_request")?;
                Ok(json!({ "kind": "saved", "credentialId": id }))
            }
            InlineLoginMode::Password => {
                let password = self.password.read(cx).value().to_string();
                if !valid_secret(&password) {
                    return Err("invalid_secret");
                }
                Ok(json!({
                    "kind": "typed",
                    "authType": "managed_password",
                    "password": password,
                }))
            }
            InlineLoginMode::Key => {
                let passphrase = self.passphrase.read(cx).value().to_string();
                if !passphrase.is_empty() && !valid_secret(&passphrase) {
                    return Err("invalid_secret");
                }
                if let Some(pem) = self.pasted_key.as_deref() {
                    if !valid_pem_key(pem) {
                        return Err("invalid_key");
                    }
                    let mut obj = json!({
                        "kind": "typed",
                        "authType": "managed_key",
                        "privateKey": pem,
                    });
                    if !passphrase.is_empty() {
                        obj["passphrase"] = json!(passphrase);
                    }
                    return Ok(obj);
                }
                let path = self.key_path.read(cx).value().trim().to_owned();
                if path.is_empty() {
                    return Err("invalid_key");
                }
                let mut obj = json!({
                    "kind": "typed",
                    "authType": "key_file",
                    "keyFilePath": path,
                });
                if !passphrase.is_empty() {
                    obj["passphrase"] = json!(passphrase);
                }
                Ok(obj)
            }
            InlineLoginMode::SshAgent => {
                let socket = self.agent_socket.read(cx).value().trim().to_owned();
                let filter = self.agent_filter.read(cx).value().trim().to_owned();
                if self.agent_preset == SshAgentProvider::Custom && socket.is_empty() {
                    return Err("invalid_socket");
                }
                let mut obj = json!({
                    "kind": "typed",
                    "authType": "ssh_agent",
                    "agentProvider": agent_provider_str(self.agent_preset),
                });
                if self.agent_preset != SshAgentProvider::System && !socket.is_empty() {
                    obj["agentSocketPath"] = json!(socket);
                }
                if !filter.is_empty() {
                    obj["agentPublicKey"] = json!(filter);
                }
                Ok(obj)
            }
            InlineLoginMode::SshConfig | InlineLoginMode::SharedPasswordChange => {
                Err("invalid_request")
            }
        }
    }

    pub(crate) fn build_inline_login(
        &self,
        display_name: &str,
        existing_cred: Option<&SshCredential>,
        keep_unbound: bool,
        encrypted: bool,
        t: Theme,
        cx: &Context<Workbench>,
    ) -> Result<Option<Value>, &'static str> {
        let create_name = || {
            existing_cred
                .filter(|_| !self.forking_shared && self.shared_cred_id.is_none())
                .map(|cred| cred.name.clone())
                .unwrap_or_else(|| default_cred_name(display_name, self.mode, t))
        };
        let can_update_in_place = |expected: SshAuthType| -> Option<&SshCredential> {
            if self.forking_shared || self.shared_cred_id.is_some() {
                return None;
            }
            existing_cred.filter(|c| c.auth_type == expected)
        };

        match self.mode {
            InlineLoginMode::SshConfig | InlineLoginMode::Saved => Ok(None),
            InlineLoginMode::SharedPasswordChange => {
                if !encrypted {
                    return Err("operation_restricted");
                }
                let cred_id = self.shared_cred_id.as_deref().ok_or("invalid_request")?;
                let password = self.password.read(cx).value().to_string();
                if !valid_secret(&password) {
                    return Err("invalid_secret");
                }
                let name = existing_cred
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| default_cred_name(display_name, self.mode, t));
                Ok(Some(json!({
                    "mode": "update",
                    "id": cred_id,
                    "name": name,
                    "authType": "managed_password",
                    "password": password,
                })))
            }
            InlineLoginMode::Password => {
                if !encrypted {
                    return Err("operation_restricted");
                }
                let password = self.password.read(cx).value().to_string();
                if password.is_empty() {
                    if keep_unbound || can_update_in_place(SshAuthType::ManagedPassword).is_some() {
                        return Ok(None);
                    }
                    return Err("invalid_secret");
                }
                if !valid_secret(&password) {
                    return Err("invalid_secret");
                }
                if let Some(existing) = can_update_in_place(SshAuthType::ManagedPassword) {
                    return Ok(Some(json!({
                        "mode": "update",
                        "id": existing.id,
                        "name": existing.name,
                        "authType": "managed_password",
                        "password": password,
                    })));
                }
                Ok(Some(json!({
                    "mode": "create",
                    "name": create_name(),
                    "authType": "managed_password",
                    "password": password,
                })))
            }
            InlineLoginMode::Key => {
                let path = self.key_path.read(cx).value().trim().to_owned();
                let passphrase = self.passphrase.read(cx).value().to_string();
                if !passphrase.is_empty() {
                    if !encrypted {
                        return Err("operation_restricted");
                    }
                    if !valid_secret(&passphrase) {
                        return Err("invalid_secret");
                    }
                }
                if let Some(pem) = self.pasted_key.as_deref() {
                    if !encrypted {
                        return Err("operation_restricted");
                    }
                    if !valid_pem_key(pem) {
                        return Err("invalid_key");
                    }
                    let mut obj =
                        if let Some(existing) = can_update_in_place(SshAuthType::ManagedKey) {
                            json!({
                                "mode": "update",
                                "id": existing.id,
                                "name": existing.name,
                                "authType": "managed_key",
                                "privateKey": pem,
                            })
                        } else {
                            json!({
                                "mode": "create",
                                "name": create_name(),
                                "authType": "managed_key",
                                "privateKey": pem,
                            })
                        };
                    if !passphrase.is_empty() {
                        obj["passphrase"] = json!(passphrase);
                    }
                    return Ok(Some(obj));
                }
                if path.is_empty() {
                    if keep_unbound && passphrase.is_empty() {
                        return Ok(None);
                    }
                    if let Some(existing) = can_update_in_place(SshAuthType::KeyFile)
                        .or_else(|| can_update_in_place(SshAuthType::ManagedKey))
                    {
                        if passphrase.is_empty() {
                            return Ok(None);
                        }
                        return Ok(Some(json!({
                            "mode": "update",
                            "id": existing.id,
                            "name": existing.name,
                            "authType": if existing.auth_type == SshAuthType::ManagedKey {
                                "managed_key"
                            } else {
                                "key_file"
                            },
                            "passphrase": passphrase,
                        })));
                    }
                    return Err("invalid_key");
                }
                let mut obj = if let Some(existing) = can_update_in_place(SshAuthType::KeyFile) {
                    json!({
                        "mode": "update",
                        "id": existing.id,
                        "name": existing.name,
                        "authType": "key_file",
                        "keyFilePath": path,
                    })
                } else {
                    json!({
                        "mode": "create",
                        "name": create_name(),
                        "authType": "key_file",
                        "keyFilePath": path,
                    })
                };
                if !passphrase.is_empty() {
                    obj["passphrase"] = json!(passphrase);
                }
                Ok(Some(obj))
            }
            InlineLoginMode::SshAgent => {
                let socket = self.agent_socket.read(cx).value().trim().to_owned();
                let filter = self.agent_filter.read(cx).value().trim().to_owned();
                if self.agent_preset == SshAgentProvider::Custom && socket.is_empty() {
                    if let Some(existing) = can_update_in_place(SshAuthType::SshAgent)
                        && existing.agent_provider == Some(SshAgentProvider::Custom)
                        && existing.has_agent_socket
                    {
                        if filter.is_empty() {
                            return Ok(None);
                        }
                    } else {
                        return Err("invalid_socket");
                    }
                }
                let mut obj = if let Some(existing) = can_update_in_place(SshAuthType::SshAgent) {
                    if existing.agent_provider == Some(self.agent_preset)
                        && socket.is_empty()
                        && filter.is_empty()
                    {
                        return Ok(None);
                    }
                    json!({
                        "mode": "update",
                        "id": existing.id,
                        "name": existing.name,
                        "authType": "ssh_agent",
                        "agentProvider": agent_provider_str(self.agent_preset),
                    })
                } else {
                    json!({
                        "mode": "create",
                        "name": create_name(),
                        "authType": "ssh_agent",
                        "agentProvider": agent_provider_str(self.agent_preset),
                    })
                };
                if self.agent_preset != SshAgentProvider::System && !socket.is_empty() {
                    obj["agentSocketPath"] = json!(socket);
                }
                if !filter.is_empty() {
                    obj["agentPublicKey"] = json!(filter);
                }
                Ok(Some(obj))
            }
        }
    }
}

impl Workbench {
    pub(super) fn init_ssh_inline_login(
        &mut self,
        editing: Option<&SshServer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let encrypted = self
            .live_ssh
            .snapshot
            .as_ref()
            .is_some_and(|s| s.encrypted_secrets);
        let existing_cred = editing
            .filter(|s| s.sign_in == SshSignIn::Credential)
            .and_then(|s| s.credential_id.as_deref())
            .and_then(|id| {
                self.live_ssh
                    .snapshot
                    .as_ref()?
                    .credentials
                    .iter()
                    .find(|c| c.id == id)
            })
            .cloned();
        let (shared_cred_id, shared_others) = match (editing, existing_cred.as_ref()) {
            (Some(srv), Some(cred)) => {
                let others: Vec<String> = self
                    .live_ssh
                    .snapshot
                    .as_ref()
                    .map(|snap| {
                        snap.servers
                            .iter()
                            .filter(|other| {
                                other.id != srv.id
                                    && other.credential_id.as_deref() == Some(cred.id.as_str())
                            })
                            .map(|other| other.display_name().to_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                if others.is_empty() {
                    (None, Vec::new())
                } else {
                    (Some(cred.id.clone()), others)
                }
            }
            _ => (None, Vec::new()),
        };

        let mode = match editing {
            Some(srv) if srv.sign_in == SshSignIn::SshConfig => InlineLoginMode::SshConfig,
            Some(_) if shared_cred_id.is_some() => InlineLoginMode::Saved,
            Some(_) => match existing_cred.as_ref().map(|c| c.auth_type) {
                Some(SshAuthType::ManagedPassword) if encrypted => InlineLoginMode::Password,
                Some(SshAuthType::KeyFile | SshAuthType::ManagedKey) => InlineLoginMode::Key,
                Some(SshAuthType::SshAgent) => InlineLoginMode::SshAgent,
                _ if encrypted => InlineLoginMode::Password,
                _ => InlineLoginMode::Key,
            },
            None => {
                if encrypted {
                    InlineLoginMode::Password
                } else {
                    InlineLoginMode::Key
                }
            }
        };
        let agent_preset = existing_cred
            .as_ref()
            .and_then(|c| c.agent_provider)
            .unwrap_or(SshAgentProvider::System);

        let keep_pw = existing_cred
            .as_ref()
            .is_some_and(|c| c.auth_type == SshAuthType::ManagedPassword);
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(if keep_pw {
                    t.setting("sshServers.editDialog.passwordKeep")
                } else {
                    t.setting("sshServers.login.passwordPlaceholderAny")
                })
        });
        let key_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.setting("sshServers.credentials.keyFilePathLabel"))
        });
        let passphrase = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t.setting("sshServers.login.passphrase"))
        });
        let agent_socket = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.setting("sshServers.credentials.agentSocketPathPlaceholder"))
        });
        let agent_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.setting("sshServers.credentials.agentPublicKeyPlaceholder"))
        });

        let mut subs = Vec::new();
        for ent in [
            &password,
            &key_path,
            &passphrase,
            &agent_socket,
            &agent_filter,
        ] {
            let key_path_id = key_path.entity_id();
            subs.push(cx.subscribe_in(
                ent,
                window,
                move |this, state, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.live_ssh.form_error = None;
                        if state.entity_id() == key_path_id
                            && let Some(login) = &mut this.live_ssh.inline_login
                            && !state.read(cx).value().trim().is_empty()
                        {
                            login.pasted_key = None;
                            let path = state.read(cx).value();
                            login.key_encrypted = this
                                .live_ssh
                                .key_files
                                .as_ref()
                                .and_then(|files| {
                                    files.iter().find(|file| file.path == path.trim())
                                })
                                .map(|file| file.encrypted);
                        }
                        this.cancel_ssh_draft_probe(cx);
                        cx.notify();
                    } else if matches!(event, InputEvent::PressEnter { .. })
                        && !state.read(cx).is_composing()
                    {
                        this.submit_ssh_server_form(cx);
                    }
                },
            ));
        }

        self.live_ssh.inline_login = Some(InlineLoginDraft {
            mode,
            password,
            key_path,
            passphrase,
            pasted_key: None,
            key_encrypted: None,
            agent_preset,
            agent_socket,
            agent_filter,
            shared_cred_id,
            shared_others,
            forking_shared: false,
            _subscriptions: subs,
        });

        if mode == InlineLoginMode::Key && self.live_ssh.key_files.is_none() {
            self.list_ssh_key_files(cx);
        } else if mode == InlineLoginMode::SshAgent {
            self.list_ssh_agent_keys(agent_preset, None, cx);
        }
    }

    pub(super) fn switch_ssh_inline_login_mode(
        &mut self,
        mode: InlineLoginMode,
        cx: &mut Context<Self>,
    ) {
        self.cancel_ssh_draft_probe(cx);
        let Some(login) = &mut self.live_ssh.inline_login else {
            return;
        };
        login.mode = mode;
        if let Some(draft) = &mut self.live_ssh.server_draft {
            draft.sign_in = if mode == InlineLoginMode::SshConfig {
                SshSignIn::SshConfig
            } else {
                SshSignIn::Credential
            };
        }
        let preset = login.agent_preset;
        self.live_ssh.form_error = None;
        self.live_ssh.draft_probe = None;
        if mode == InlineLoginMode::Key && self.live_ssh.key_files.is_none() {
            self.list_ssh_key_files(cx);
        } else if mode == InlineLoginMode::SshAgent {
            self.list_ssh_agent_keys(preset, None, cx);
        }
        cx.notify();
    }

    pub(super) fn choose_ssh_inline_key_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_ssh_available() || self.live_ssh.busy() {
            return;
        }
        let Some(login) = &self.live_ssh.inline_login else {
            return;
        };
        let key_path_id = login.key_path.entity_id();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let selection = dialog.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    let Some(login) = this
                        .live_ssh
                        .inline_login
                        .as_mut()
                        .filter(|l| l.key_path.entity_id() == key_path_id)
                    else {
                        return;
                    };
                    let file = match selection {
                        Ok(Ok(None)) => return,
                        Ok(Ok(Some(paths))) if paths.len() == 1 => {
                            paths[0].to_str().map(str::to_owned)
                        }
                        _ => None,
                    };
                    if let Some(file) = file {
                        #[cfg(windows)]
                        let file = file.strip_prefix(r"\\?\").unwrap_or(&file).to_owned();
                        login.pasted_key = None;
                        login.key_encrypted = None;
                        login
                            .key_path
                            .update(cx, |s, cx| s.set_value(file, window, cx));
                        this.live_ssh.form_error = None;
                    } else {
                        this.live_ssh.form_error = Some("invalid_key".to_owned());
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn paste_ssh_inline_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_ssh_draft_probe(cx);
        let Some(login) = &mut self.live_ssh.inline_login else {
            return;
        };
        let value = cx.read_from_clipboard().and_then(|item| item.text());
        if let Some(pem) = value.as_deref().map(str::trim).filter(|p| valid_pem_key(p)) {
            login
                .key_path
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            let encrypted = pem.contains("ENCRYPTED") || pem.contains("bcrypt");
            login.pasted_key = Some(pem.to_owned());
            login.key_encrypted = Some(encrypted);
            self.live_ssh.form_error = None;
        } else {
            self.live_ssh.form_error = Some("invalid_key".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn open_ssh_quick_password(
        &mut self,
        server_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_ssh_available() || self.live_ssh.busy() {
            return;
        }
        if !self.live_ssh.snapshot.as_ref().is_some_and(|snap| {
            snap.encrypted_secrets
                && snap.servers.iter().any(|s| {
                    s.id == server_id
                        && s.sign_in == SshSignIn::Credential
                        && s.login_issue().is_none()
                })
        }) {
            return;
        }
        self.live_ssh.notice = None;
        self.settings.open_menu = None;
        let t = self.theme;
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t.setting("sshServers.editDialog.newPassword"))
        });
        password.update(cx, |s, cx| s.focus(window, cx));
        let sub = cx.subscribe_in(
            &password,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(qp) = &mut this.live_ssh.quick_password {
                        qp.error = None;
                    }
                    cx.notify();
                } else if matches!(event, InputEvent::PressEnter { .. })
                    && !state.read(cx).is_composing()
                {
                    this.submit_ssh_quick_password(cx);
                }
            },
        );
        self.live_ssh.quick_password = Some(QuickPasswordDraft {
            server_id,
            password,
            error: None,
            _subscription: sub,
        });
        cx.notify();
    }

    pub(crate) fn submit_ssh_quick_password(&mut self, cx: &mut Context<Self>) {
        if !self.local_ssh_available() || self.live_ssh.busy() {
            return;
        }
        let Some(snap) = self.live_ssh.snapshot.clone() else {
            return;
        };
        if !snap.encrypted_secrets {
            if let Some(qp) = &mut self.live_ssh.quick_password {
                qp.error = Some("operation_restricted".to_owned());
            }
            cx.notify();
            return;
        }
        let Some(qp) = &self.live_ssh.quick_password else {
            return;
        };
        if qp.password.read(cx).is_composing() {
            return;
        }
        let password = qp.password.read(cx).value().to_string();
        if !valid_secret(&password) {
            if let Some(qp) = &mut self.live_ssh.quick_password {
                qp.error = Some("invalid_secret".to_owned());
            }
            cx.notify();
            return;
        }
        let Some(srv) = snap.servers.iter().find(|s| s.id == qp.server_id) else {
            self.live_ssh.quick_password = None;
            cx.notify();
            return;
        };
        if srv.sign_in != SshSignIn::Credential || srv.login_issue().is_some() {
            self.live_ssh.quick_password = None;
            self.live_ssh.notice = Some((false, "conflict".into()));
            cx.notify();
            return;
        }
        let existing_cred = srv.credential_id.as_deref().and_then(|id| {
            snap.credentials
                .iter()
                .find(|c| c.id == id && c.auth_type == SshAuthType::ManagedPassword)
        });
        let inline_login = match existing_cred {
            Some(cred) => json!({
                "mode": "update",
                "id": cred.id,
                "name": cred.name,
                "authType": "managed_password",
                "password": password,
            }),
            None => json!({
                "mode": "create",
                "name": default_cred_name(srv.display_name(), InlineLoginMode::Password, self.theme),
                "authType": "managed_password",
                "password": password,
            }),
        };
        let tier = match srv.tier.unwrap_or(super::SshTier::Standard) {
            super::SshTier::Standard => "standard",
            super::SshTier::Production => "production",
        };
        let payload = json!({
            "action": "upsertServer",
            "id": srv.id,
            "alias": srv.alias,
            "name": srv.name,
            "host": srv.host,
            "port": srv.port,
            "username": srv.username,
            "tier": tier,
            "note": srv.note,
            "jumpServerId": srv.jump_server_id,
            "signIn": "credential",
            "credentialId": srv.credential_id,
            "inlineLogin": inline_login,
            "expectedRevision": snap.revision,
        });
        self.dispatch_ssh_mutation(payload, cx);
        if self.live_ssh.pending_token.is_some() {
            self.live_ssh.quick_password = None;
        }
    }

    pub(super) fn render_quick_password_panel(
        &self,
        t: Theme,
        snap: &Snapshot,
        srv: &SshServer,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let qp = self
            .live_ssh
            .quick_password
            .as_ref()
            .filter(|q| q.server_id == srv.id)?;
        let shared_others: Vec<&str> = srv
            .credential_id
            .as_deref()
            .and_then(|id| {
                let cred = snap.credentials.iter().find(|c| c.id == id)?;
                (cred.auth_type == SshAuthType::ManagedPassword).then_some(id)
            })
            .map(|id| {
                snap.servers
                    .iter()
                    .filter(|other| {
                        other.id != srv.id && other.credential_id.as_deref() == Some(id)
                    })
                    .map(|other| other.display_name())
                    .collect()
            })
            .unwrap_or_default();

        let mut box_el = col()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("accent"))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(
                        t.setting("sshServers.passwordDialog.title")
                            .replace("{{name}}", srv.display_name()),
                    ),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.passwordDialog.sub")),
            )
            .child(super::view::secret_input(
                t,
                t.setting("sshServers.editDialog.newPassword"),
                &qp.password,
                true,
            ));
        if !shared_others.is_empty() {
            let names = shared_others
                .iter()
                .take(2)
                .copied()
                .collect::<Vec<_>>()
                .join("、");
            box_el = box_el.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(
                        t.setting("sshServers.passwordDialog.sharedNote")
                            .replace("{{other}}", &names),
                    ),
            );
        }
        if let Some(code) = qp.error.as_deref() {
            box_el = box_el.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("danger"))
                    .child(safe_error_text(code, t)),
            );
        }
        Some(
            box_el.child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(ghost_btn(
                        t,
                        "btn-ssh-quick-pw-cancel",
                        t.setting("sshServers.actions.cancel"),
                        cx,
                        |this, _, cx| {
                            this.live_ssh.quick_password = None;
                            cx.notify();
                        },
                    ))
                    .child(primary_btn(
                        t,
                        "btn-ssh-quick-pw-save",
                        t.setting("sshServers.editDialog.saveAndCheck"),
                        None,
                        cx,
                        |this, _, cx| this.submit_ssh_quick_password(cx),
                    )),
            ),
        )
    }

    pub(super) fn render_inline_login_section(
        &self,
        t: Theme,
        snap: &Snapshot,
        draft: &ServerDraft,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(login) = &self.live_ssh.inline_login else {
            return self.server_credential_field(snap, draft, cx);
        };
        let busy = self.live_ssh.busy();
        let encrypted = snap.encrypted_secrets;

        let mut section = col().gap(px(8.)).min_w_0();
        let editing = snap
            .servers
            .iter()
            .find(|s| Some(s.id.as_str()) == draft.editing_id());
        let current = editing
            .and_then(|server| server.credential_id.as_ref())
            .and_then(|id| snap.credentials.iter().find(|c| &c.id == id));
        if let Some(server) = editing
            && let Some(issue) = server.login_issue()
            && login.mode != InlineLoginMode::Saved
        {
            section = section.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(t.c("settings-warn-bg"))
                    .text_color(t.c("settings-warn-ink"))
                    .text_size(px(t.ui - 1.))
                    .child(issue.message(t, server)),
            );
        }

        // Shared credential notice in Edit mode (matches upstream SshEditDialog).
        if let Some(shared_id) = login.shared_cred_id.as_deref()
            && !login.forking_shared
            && login.mode == InlineLoginMode::Saved
        {
            let cred = snap.credentials.iter().find(|c| c.id == shared_id);
            let is_password = cred.is_some_and(|c| c.auth_type == SshAuthType::ManagedPassword);
            let names = login
                .shared_others
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            let title = if is_password {
                t.setting("sshServers.editDialog.sharedPassword")
                    .replace("{{name}}", &names)
            } else {
                t.setting("sshServers.editDialog.sharedKey")
                    .replace("{{name}}", &names)
            };
            let sub = t
                .setting("sshServers.editDialog.sharedSub")
                .replace("{{name}}", &names);
            return section.child(
                col()
                    .p(px(10.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(sub)),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .when(is_password && encrypted, |el| {
                                el.child(secondary_btn(
                                    t,
                                    "btn-ssh-shared-change-pw",
                                    t.setting("sshServers.editDialog.changePassword"),
                                    None,
                                    cx,
                                    |this, _, cx| {
                                        this.switch_ssh_inline_login_mode(
                                            InlineLoginMode::SharedPasswordChange,
                                            cx,
                                        );
                                    },
                                ))
                            })
                            .child(ghost_btn(
                                t,
                                "btn-ssh-shared-use-own",
                                t.setting("sshServers.editDialog.useOwn"),
                                cx,
                                move |this, _, cx| {
                                    if let Some(l) = &mut this.live_ssh.inline_login {
                                        l.forking_shared = true;
                                    }
                                    if let Some(d) = &mut this.live_ssh.server_draft {
                                        d.credential_id = None;
                                    }
                                    this.switch_ssh_inline_login_mode(
                                        if encrypted {
                                            InlineLoginMode::Password
                                        } else {
                                            InlineLoginMode::Key
                                        },
                                        cx,
                                    );
                                    cx.notify();
                                },
                            )),
                    ),
            );
        }

        if login.mode == InlineLoginMode::SharedPasswordChange {
            let names = login
                .shared_others
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            return section
                .child(super::view::secret_input(
                    t,
                    t.setting("sshServers.editDialog.newPassword"),
                    &login.password,
                    true,
                ))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(
                                    t.setting("sshServers.passwordDialog.sharedNote")
                                        .replace("{{other}}", &names),
                                ),
                        )
                        .child(ghost_btn(
                            t,
                            "btn-ssh-shared-pw-keep",
                            t.setting("sshServers.editDialog.keepIt"),
                            cx,
                            |this, _, cx| {
                                this.switch_ssh_inline_login_mode(InlineLoginMode::Saved, cx);
                            },
                        )),
                );
        }

        let mut methods: Vec<(InlineLoginMode, &'static str)> = Vec::new();
        if draft.from_config {
            methods.push((
                InlineLoginMode::SshConfig,
                t.setting("sshServers.login.methodConfig"),
            ));
        }
        methods.push((
            InlineLoginMode::Password,
            t.setting("sshServers.login.methodPassword"),
        ));
        methods.push((
            InlineLoginMode::Key,
            t.setting("sshServers.login.methodKey"),
        ));
        methods.push((
            InlineLoginMode::SshAgent,
            t.setting("sshServers.login.methodAgent"),
        ));
        if !snap.credentials.is_empty() {
            methods.push((
                InlineLoginMode::Saved,
                t.setting("sshServers.login.useSaved"),
            ));
        }

        section = section
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("sshServers.login.method")),
            )
            .child(row().flex_wrap().gap(px(6.)).child(segmented_when(
                t,
                "seg-ssh-inline-login-method",
                login.mode,
                &methods,
                |m| !busy && (encrypted || m != InlineLoginMode::Password),
                cx,
                |this, m, _, cx| this.switch_ssh_inline_login_mode(m, cx),
            )));

        match login.mode {
            InlineLoginMode::SshConfig => {
                section = section.child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("sshServers.login.configHint")),
                );
            }
            InlineLoginMode::Saved => {
                section = section.child(self.server_credential_field(snap, draft, cx));
            }
            InlineLoginMode::Password => {
                section = section
                    .child(super::view::secret_input(
                        t,
                        t.setting("sshServers.login.methodPassword"),
                        &login.password,
                        true,
                    ))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("sshServers.login.passwordHint")),
                    );
            }
            InlineLoginMode::Key => {
                if self.live_ssh.key_files_loading {
                    section = section.child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("sshServers.login.lookingForKeys")),
                    );
                } else if self.live_ssh.key_files_error {
                    section = section.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(t.tr(
                                "Could not list SSH keys. Scan again or choose a file.",
                                "无法列出 SSH 密钥，请重新扫描或选择文件。",
                            )),
                    );
                } else if self.live_ssh.key_files.as_ref().is_some_and(Vec::is_empty) {
                    section = section.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("sshServers.login.noKeysFound")),
                    );
                } else if let Some(files) = self.live_ssh.key_files.as_ref()
                    && !files.is_empty()
                {
                    let mut chips = row().flex_wrap().gap(px(6.));
                    for (idx, file) in files.iter().take(6).enumerate() {
                        let path = file.path.clone();
                        let enc = file.encrypted;
                        let mut label = file.display_path.clone();
                        if let Some(algo) = file.algorithm.as_deref() {
                            label.push_str(" · ");
                            label.push_str(algo);
                        }
                        if enc {
                            label.push_str(if t.zh {
                                " · 有口令"
                            } else {
                                " · passphrase"
                            });
                        }
                        chips = chips.child(secondary_btn(
                            t,
                            ("ssh-inline-key-chip", idx),
                            &label,
                            None,
                            cx,
                            move |this, window, cx| {
                                if let Some(l) = &mut this.live_ssh.inline_login {
                                    l.pasted_key = None;
                                    l.key_encrypted = Some(enc);
                                    l.key_path
                                        .update(cx, |s, cx| s.set_value(path.clone(), window, cx));
                                    this.live_ssh.form_error = None;
                                    cx.notify();
                                }
                            },
                        ));
                    }
                    section = section.child(chips);
                }
                if login.pasted_key.is_some() {
                    section = section.child(
                        row()
                            .gap(px(8.))
                            .child(status_pill(
                                t,
                                PillTone::Accent,
                                t.tr("Private key pasted · hidden", "已粘贴私钥 · 内容已隐藏"),
                            ))
                            .child(ghost_btn(
                                t,
                                "btn-ssh-inline-key-clear-paste",
                                t.setting("sshServers.actions.remove"),
                                cx,
                                |this, _, cx| {
                                    this.cancel_ssh_draft_probe(cx);
                                    if let Some(l) = &mut this.live_ssh.inline_login {
                                        l.pasted_key = None;
                                        l.key_encrypted = None;
                                        cx.notify();
                                    }
                                },
                            )),
                    );
                } else {
                    section = section.child(super::view::field_input(
                        t,
                        t.setting("sshServers.credentials.keyFilePathLabel"),
                        &login.key_path,
                        true,
                    ));
                }
                section = section.child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(secondary_btn(
                            t,
                            "btn-ssh-inline-key-browse",
                            t.setting("sshServers.login.chooseFile"),
                            None,
                            cx,
                            |this, window, cx| this.choose_ssh_inline_key_file(window, cx),
                        ))
                        .when(encrypted, |el| {
                            el.child(ghost_btn(
                                t,
                                "btn-ssh-inline-key-paste",
                                t.setting("sshServers.login.pasteKey"),
                                cx,
                                |this, window, cx| this.paste_ssh_inline_key(window, cx),
                            ))
                        })
                        .child(ghost_btn(
                            t,
                            "btn-ssh-inline-key-scan",
                            t.tr("Scan ~/.ssh", "扫描 ~/.ssh"),
                            cx,
                            |this, _, cx| this.list_ssh_key_files(cx),
                        )),
                );
                if encrypted {
                    section = section.child(super::view::secret_input(
                        t,
                        t.setting("sshServers.login.passphrase"),
                        &login.passphrase,
                        true,
                    ));
                    if login.key_encrypted == Some(true) {
                        section = section.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("sshServers.login.passphraseHint")),
                        );
                    }
                }
            }
            InlineLoginMode::SshAgent => {
                let preset = login.agent_preset;
                section = section
                    .child(row().flex_wrap().gap(px(6.)).child(segmented_when(
                        t,
                        "seg-ssh-inline-agent-preset",
                        preset,
                        &[
                            (
                                SshAgentProvider::System,
                                t.setting("sshServers.credentials.agentProviders.system"),
                            ),
                            (
                                SshAgentProvider::OnePassword,
                                t.setting("sshServers.credentials.agentProviders.1password"),
                            ),
                            (
                                SshAgentProvider::Custom,
                                t.setting("sshServers.credentials.agentProviders.custom"),
                            ),
                        ],
                        |_| !busy,
                        cx,
                        |this, next, _, cx| {
                            this.cancel_ssh_draft_probe(cx);
                            if let Some(l) = &mut this.live_ssh.inline_login {
                                l.agent_preset = next;
                            }
                            let sock = this
                                .live_ssh
                                .inline_login
                                .as_ref()
                                .map(|l| l.agent_socket.read(cx).value().trim().to_owned())
                                .filter(|s| !s.is_empty());
                            this.list_ssh_agent_keys(next, sock, cx);
                            cx.notify();
                        },
                    )))
                    .when(preset != SshAgentProvider::System, |el| {
                        el.child(super::view::field_input(
                            t,
                            t.setting("sshServers.login.agentSocket"),
                            &login.agent_socket,
                            true,
                        ))
                    })
                    .child(row().child(secondary_btn(
                        t,
                        "btn-ssh-inline-agent-refresh",
                        t.tr("Query agent keys", "读取 Agent 公钥"),
                        Some("RefreshIcon"),
                        cx,
                        move |this, _, cx| {
                            let sock = this
                                .live_ssh
                                .inline_login
                                .as_ref()
                                .map(|l| l.agent_socket.read(cx).value().trim().to_owned())
                                .filter(|s| !s.is_empty());
                            this.list_ssh_agent_keys(preset, sock, cx);
                        },
                    )));
                match self.live_ssh.agent_keys.as_ref() {
                    Some(AgentKeysState::Loading) => {
                        section = section.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("sshServers.login.agentLooking")),
                        );
                    }
                    Some(AgentKeysState::Unavailable(_)) => {
                        section = section.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("sshServers.login.agentUnavailable")),
                        );
                    }
                    Some(AgentKeysState::Ok(keys)) if keys.is_empty() => {
                        section = section.child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.setting("sshServers.login.agentEmpty")),
                        );
                    }
                    Some(AgentKeysState::Ok(keys)) => {
                        let mut chips = row().flex_wrap().gap(px(6.));
                        for (idx, key) in keys.iter().take(6).enumerate() {
                            let fp = key.fingerprint.clone();
                            let label = if key.comment.is_empty() {
                                format!("{} · {}", key.algorithm, key.fingerprint)
                            } else {
                                format!("{} ({})", key.comment, key.algorithm)
                            };
                            chips = chips.child(secondary_btn(
                                t,
                                ("ssh-inline-agent-key", idx),
                                &label,
                                None,
                                cx,
                                move |this, window, cx| {
                                    if let Some(l) = &mut this.live_ssh.inline_login {
                                        l.agent_filter.update(cx, |s, cx| {
                                            s.set_value(fp.clone(), window, cx)
                                        });
                                        cx.notify();
                                    }
                                },
                            ));
                        }
                        section = section.child(chips);
                    }
                    None => {}
                }
                section = section.child(super::view::field_input(
                    t,
                    t.setting("sshServers.credentials.agentPublicKeyLabel"),
                    &login.agent_filter,
                    true,
                ));
            }
            InlineLoginMode::SharedPasswordChange => {}
        }

        if !login.forking_shared
            && !matches!(
                login.mode,
                InlineLoginMode::Saved | InlineLoginMode::SshConfig
            )
            && let Some(cred) = current
        {
            section = section.child(cred.login_details(t, self.settings.code_family(), cx));
        }
        section
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_user_host_and_port_from_pasted_ssh_addresses() {
        assert_eq!(
            parse_ssh_address("root@1.2.3.4:2222"),
            Some((Some("root".into()), "1.2.3.4".into(), Some(2222)))
        );
        assert_eq!(
            parse_ssh_address("deploy@host.example"),
            Some((Some("deploy".into()), "host.example".into(), None))
        );
        assert_eq!(
            parse_ssh_address("10.0.0.5:2200"),
            Some((None, "10.0.0.5".into(), Some(2200)))
        );
        assert_eq!(
            parse_ssh_address("ops@[2001:db8::1]:2222"),
            Some((Some("ops".into()), "2001:db8::1".into(), Some(2222)))
        );
        assert_eq!(parse_ssh_address("plain.host.example"), None);
        assert_eq!(parse_ssh_address("bad@host:0"), None);
        assert_eq!(parse_ssh_address("has space@host:22"), None);
        assert_eq!(parse_ssh_address("user@-badhost:22"), None);
    }
}
