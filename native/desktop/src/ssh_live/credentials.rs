//! Short-lived, local-only SSH credential editor. Secrets are write-only and
//! never enter snapshots, ordinary settings, recent paths or UI notifications.
use super::{PendingKind, SshAgentProvider, SshAuthType, SshCredential, State};
use crate::{
    Workbench,
    actions::Overlay,
    settings::{SectionId, SubPage},
};
use gpui::{AppContext as _, Context, Entity, PathPromptOptions, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

pub(super) struct CredentialDraft {
    pub(super) editing: Option<SshCredential>,
    pub(super) kind: SshAuthType,
    pub(super) agent_preset: SshAgentProvider,
    pub(super) confirming: bool,
    pub(super) name: Entity<InputState>,
    pub(super) secret: Entity<InputState>,
    pub(super) path: Entity<InputState>,
    pub(super) filter: Entity<InputState>,
    pub(super) clear_passphrase: bool,
    pub(super) clear_filter: bool,
    pub(super) clear_socket: bool,
    pub(super) pasted: Option<String>,
    pub(super) inspected: Option<bool>,
    inspecting: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl CredentialDraft {
    pub(super) fn fields(&self) -> [&Entity<InputState>; 4] {
        [&self.name, &self.secret, &self.path, &self.filter]
    }
    pub(super) fn retaining(&self) -> Option<&SshCredential> {
        self.editing.as_ref().filter(|e| e.auth_type == self.kind)
    }
}

// Deliberately omit Debug and serialization on the transient form. Only an
// explicitly confirmed edit can construct a credential service request.
struct Fields<'a> {
    editing: Option<&'a SshCredential>,
    kind: SshAuthType,
    agent: SshAgentProvider,
    name: &'a str,
    secret: &'a str,
    path: &'a str,
    pasted: Option<&'a str>,
    filter: &'a str,
    clear_filter: bool,
    clear_socket: bool,
    clear_passphrase: bool,
}

impl Fields<'_> {
    fn payload(&self, encrypted: bool, revision: u64) -> Result<Value, &'static str> {
        use SshAuthType::*;
        let name = self.name.trim();
        let path = self.path.trim();
        let filter = self.filter.trim();
        let retained = self.editing.filter(|e| e.auth_type == self.kind);
        if name.is_empty() || name.encode_utf16().count() > 80 || name.chars().any(char::is_control)
        {
            return Err("invalid_cred_name");
        }
        if !encrypted
            && (matches!(self.kind, ManagedKey | ManagedPassword) || !self.secret.is_empty())
        {
            return Err("operation_restricted");
        }
        if self.secret.len() > 4096 || self.secret.contains(['\0', '\r', '\n']) {
            return Err("invalid_secret");
        }
        let mut payload = json!({"action":"upsertCredential","name":name,"expectedRevision":revision,"confirmed":true});
        if let Some(existing) = self.editing {
            payload["id"] = json!(existing.id);
        }
        match self.kind {
            ManagedKey | KeyFile => {
                payload["authType"] = json!(if self.kind == ManagedKey {
                    "managed_key"
                } else {
                    "key_file"
                });
                if let Some(pem) = self.pasted.filter(|_| self.kind == ManagedKey) {
                    if !path.is_empty() || !valid_pem(pem) {
                        return Err("invalid_key");
                    }
                    payload["privateKey"] = json!(pem);
                } else if !path.is_empty() {
                    payload["keyFilePath"] = json!(path);
                } else if retained.is_none() || (self.kind == ManagedKey && !self.secret.is_empty())
                {
                    return Err("invalid_key");
                }
                if !self.secret.is_empty() {
                    payload["passphrase"] = json!(self.secret);
                } else if self.kind == KeyFile && self.clear_passphrase && retained.is_some() {
                    payload["clearPassphrase"] = json!(true);
                }
            }
            ManagedPassword => {
                if self.secret.is_empty() && retained.is_none() {
                    return Err("invalid_secret");
                }
                payload["authType"] = json!("managed_password");
                if !self.secret.is_empty() {
                    payload["password"] = json!(self.secret);
                }
            }
            SshAgent => {
                payload["authType"] = json!("ssh_agent");
                payload["agentProvider"] = json!(match self.agent {
                    SshAgentProvider::System => "system",
                    SshAgentProvider::OnePassword => "1password",
                    SshAgentProvider::Custom => "custom",
                });
                if self.agent == SshAgentProvider::Custom
                    && path.is_empty()
                    && !retained
                        .is_some_and(|e| e.agent_provider == Some(self.agent) && e.has_agent_socket)
                {
                    return Err("invalid_socket");
                }
                if self.agent != SshAgentProvider::System && (!path.is_empty() || self.clear_socket)
                {
                    payload["agentSocketPath"] = json!(path);
                }
                if !filter.is_empty() || self.clear_filter {
                    payload["agentPublicKey"] = json!(filter);
                }
            }
        }
        Ok(payload)
    }
}

fn valid_pem(value: &str) -> bool {
    value.len() <= 64 * 1024
        && !value.contains('\0')
        && ["RSA", "EC", "DSA", "OPENSSH"].iter().any(|ty| {
            value.starts_with(&format!("-----BEGIN {ty} PRIVATE KEY-----"))
                && value.ends_with(&format!("-----END {ty} PRIVATE KEY-----"))
        })
}

impl State {
    pub(super) fn close_credential_form(&mut self) {
        if matches!(self.pending_token, Some((_, PendingKind::InspectKey))) {
            self.pending_token = None;
        }
        self.cred_draft = None;
        self.form_error = None;
    }

    pub(super) fn receive_key_inspection(
        &mut self,
        result: Result<Value, String>,
        cx: &mut Context<Workbench>,
    ) {
        let Some(draft) = self.cred_draft.as_mut() else {
            return;
        };
        let Some(file) = draft.inspecting.take() else {
            return;
        };
        if file != draft.path.read(cx).value().trim() {
            return;
        }
        match result {
            Ok(value)
                if matches!(value["format"].as_str(), Some("openssh" | "pem"))
                    && value["encrypted"].is_boolean() =>
            {
                draft.inspected = value["encrypted"].as_bool();
                self.form_error = None;
            }
            Err(code) if code == "conflict" => self.form_error = Some(code),
            _ => self.form_error = Some("invalid_key".to_owned()),
        }
    }
}

impl Workbench {
    fn active_credential_form(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::Devtools
            && self.settings.subpage == Some(SubPage::SshCredentials)
            && self.settings.host_scope.is_none()
            && self.live.is_some()
            && self.services_ready()
            && !self.is_remote_workspace()
            && !self.live_ssh.busy()
    }

    pub(super) fn open_ssh_cred_form(
        &mut self,
        editing: Option<SshCredential>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.active_credential_form() {
            return;
        }
        let encrypted = self
            .live_ssh
            .snapshot
            .as_ref()
            .is_some_and(|s| s.encrypted_secrets);
        let kind = editing
            .as_ref()
            .map(|e| e.auth_type)
            .unwrap_or(if encrypted {
                SshAuthType::ManagedKey
            } else {
                SshAuthType::SshAgent
            });
        let name = editing
            .as_ref()
            .map_or_else(String::new, |e| e.name.clone());
        let agent = editing
            .as_ref()
            .and_then(|e| e.agent_provider)
            .unwrap_or(SshAgentProvider::System);
        self.reset_credential_inputs(editing, kind, agent, name, window, cx);
    }

    pub(super) fn switch_ssh_credential_kind(
        &mut self,
        kind: SshAuthType,
        agent: SshAgentProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.active_credential_form() {
            return;
        }
        let Some(draft) = &self.live_ssh.cred_draft else {
            return;
        };
        if draft.kind == kind && draft.agent_preset == agent {
            return;
        }
        let name = draft.name.read(cx).value().to_string();
        let editing = draft.editing.clone();
        self.reset_credential_inputs(editing, kind, agent, name, window, cx);
    }

    fn reset_credential_inputs(
        &mut self,
        editing: Option<SshCredential>,
        kind: SshAuthType,
        agent_preset: SshAgentProvider,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.live_ssh.clear_transient();
        self.live_ssh.close_add();
        let retained = editing.as_ref().is_some_and(|e| e.auth_type == kind);
        let keep = t.setting("sshServers.credentials.keepExistingPlaceholder");
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let secret = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(if retained {
                    keep
                } else if kind == SshAuthType::ManagedPassword {
                    t.setting("sshServers.credentials.passwordLabel")
                } else {
                    t.setting("sshServers.credentials.optional")
                })
        });
        let path = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if retained {
                t.tr("Leave empty to keep the current path", "留空保留现有路径")
            } else if kind == SshAuthType::SshAgent {
                t.setting("sshServers.credentials.agentSocketPathPlaceholder")
            } else {
                t.setting("sshServers.credentials.keyFilePathLabel")
            })
        });
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if retained {
                t.tr("Leave empty to keep the current filter", "留空保留现有限定")
            } else {
                t.setting("sshServers.credentials.agentPublicKeyPlaceholder")
            })
        });
        let mut subscriptions = Vec::new();
        for ent in [&name, &secret, &path, &filter] {
            subscriptions.push(cx.subscribe_in(
                ent,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    let Some(draft) = &mut this.live_ssh.cred_draft else {
                        return;
                    };
                    if matches!(event, InputEvent::Change) {
                        draft.confirming = false;
                        if draft.path.entity_id() == state.entity_id() {
                            draft.inspected = None;
                            draft.inspecting = None;
                            draft.clear_socket = false;
                            if !state.read(cx).value().trim().is_empty() {
                                draft.pasted = None
                            }
                        }
                        if draft.filter.entity_id() == state.entity_id() {
                            draft.clear_filter = false
                        }
                        if draft.secret.entity_id() == state.entity_id() {
                            draft.clear_passphrase = false
                        }
                        this.live_ssh.form_error = None;
                        cx.notify();
                    } else if matches!(event, InputEvent::PressEnter { .. })
                        && !state.read(cx).is_composing()
                    {
                        this.submit_ssh_cred_form(window, cx);
                    }
                },
            ));
        }
        self.live_ssh.cred_draft = Some(CredentialDraft {
            editing,
            kind,
            agent_preset,
            confirming: false,
            name,
            secret,
            path,
            filter,
            pasted: None,
            inspected: None,
            inspecting: None,
            clear_filter: false,
            clear_socket: false,
            clear_passphrase: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(super) fn choose_ssh_key_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_credential_form() {
            return;
        }
        let Some(draft) = self
            .live_ssh
            .cred_draft
            .as_ref()
            .filter(|d| matches!(d.kind, SshAuthType::ManagedKey | SshAuthType::KeyFile))
        else {
            return;
        };
        let form = draft.path.entity_id();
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
                    if !this.active_credential_form() {
                        return;
                    }
                    let Some(draft) = this
                        .live_ssh
                        .cred_draft
                        .as_mut()
                        .filter(|d| d.path.entity_id() == form)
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
                        draft.pasted = None;
                        draft.confirming = false;
                        draft.inspected = None;
                        draft.path.update(cx, |s, cx| s.set_value(file, window, cx));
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

    pub(super) fn paste_ssh_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_credential_form() {
            return;
        }
        let Some(draft) = self
            .live_ssh
            .cred_draft
            .as_mut()
            .filter(|d| d.kind == SshAuthType::ManagedKey)
        else {
            return;
        };
        let value = cx.read_from_clipboard().and_then(|item| item.text());
        if let Some(pem) = value.as_deref().map(str::trim).filter(|pem| valid_pem(pem)) {
            draft
                .path
                .update(cx, |s, cx| s.set_value(String::new(), window, cx));
            draft.pasted = Some(pem.to_owned());
            draft.inspected = None;
            draft.confirming = false;
            self.live_ssh.form_error = None;
        } else {
            self.live_ssh.form_error = Some("invalid_key".to_owned());
        }
        cx.notify();
    }

    pub(super) fn inspect_ssh_key_file(&mut self, cx: &mut Context<Self>) {
        if !self.active_credential_form() {
            return;
        }
        let Some(snap) = &self.live_ssh.snapshot else {
            return;
        };
        let Some(draft) = self
            .live_ssh
            .cred_draft
            .as_mut()
            .filter(|d| matches!(d.kind, SshAuthType::ManagedKey | SshAuthType::KeyFile))
        else {
            return;
        };
        let path = draft.path.read(cx).value().trim().to_owned();
        if path.is_empty() {
            return;
        }
        draft.inspected = None;
        draft.confirming = false;
        draft.inspecting = Some(path.clone());
        let data = json!({"action":"inspectKeyFile","expectedRevision":snap.revision,"confirmed":true,"keyFilePath":path});
        if let Some(token) = self.send_service("ssh", 0, data, cx) {
            self.live_ssh.pending_token = Some((token, PendingKind::InspectKey));
        } else {
            self.live_ssh.form_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(super) fn submit_ssh_cred_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.active_credential_form() {
            return;
        }
        let Some(snap) = &self.live_ssh.snapshot else {
            return;
        };
        let Some(draft) = &mut self.live_ssh.cred_draft else {
            return;
        };
        if draft.fields().iter().any(|ent| ent.read(cx).is_composing()) {
            return;
        }
        let values = Fields {
            editing: draft.editing.as_ref(),
            kind: draft.kind,
            agent: draft.agent_preset,
            name: &draft.name.read(cx).value(),
            secret: &draft.secret.read(cx).value(),
            path: &draft.path.read(cx).value(),
            filter: &draft.filter.read(cx).value(),
            pasted: draft.pasted.as_deref(),
            clear_filter: draft.clear_filter,
            clear_socket: draft.clear_socket,
            clear_passphrase: draft.clear_passphrase,
        };
        let payload = match values.payload(snap.encrypted_secrets, snap.revision) {
            Ok(payload) => payload,
            Err(code) => {
                self.live_ssh.form_error = Some(code.to_owned());
                draft.confirming = false;
                cx.notify();
                return;
            }
        };
        if !draft.confirming {
            draft.confirming = true;
            self.live_ssh.form_error = None;
            cx.notify();
            return;
        }
        self.dispatch_ssh_mutation(payload, cx);
        if self.live_ssh.pending_token.is_some() {
            // Drop all inputs, subscriptions and undo history as soon as queued.
            self.live_ssh.close_credential_form();
        } else {
            self.live_ssh.form_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(kind: SshAuthType) -> Fields<'static> {
        Fields {
            editing: None,
            kind,
            agent: SshAgentProvider::System,
            name: "Test",
            secret: "",
            path: "",
            pasted: None,
            filter: "",
            clear_filter: false,
            clear_passphrase: false,
            clear_socket: false,
        }
    }

    #[test]
    fn password_rotation_and_key_selection_never_send_unrelated_fields() {
        let mut form = draft(SshAuthType::ManagedPassword);
        assert!(matches!(form.payload(true, 3), Err("invalid_secret")));
        form.secret = "synthetic";
        form.path = "/unused";
        form.filter = "unused";
        assert!(matches!(
            form.payload(false, 3),
            Err("operation_restricted")
        ));
        let password = form.payload(true, 3).unwrap();
        assert_eq!(password["expectedRevision"], 3);
        assert_eq!(password["authType"], "managed_password");
        assert!(password.get("agentPublicKey").is_none() && password.get("keyFilePath").is_none());
        let mut key = draft(SshAuthType::ManagedKey);
        key.pasted = Some("not a private key");
        assert!(matches!(key.payload(true, 3), Err("invalid_key")));
        key.pasted = Some("-----BEGIN EC PRIVATE KEY-----\nfixture\n-----END EC PRIVATE KEY-----");
        key.path = "/conflict";
        assert!(matches!(key.payload(true, 3), Err("invalid_key")));
        key.path = "";
        assert!(matches!(key.payload(false, 3), Err("operation_restricted")));
        let pasted = key.payload(true, 3).unwrap();
        assert!(pasted.get("privateKey").is_some() && pasted.get("keyFilePath").is_none());
        let mut file = draft(SshAuthType::KeyFile);
        file.path = "/fixture";
        assert_eq!(file.payload(false, 4).unwrap()["keyFilePath"], "/fixture");
        file.secret = "synthetic";
        assert!(matches!(
            file.payload(false, 4),
            Err("operation_restricted")
        ));
    }

    #[test]
    fn edit_retains_saved_data_until_explicit_removal() {
        let saved: SshCredential = serde_json::from_value(json!({
            "id":"fixture","name":"Saved agent","authType":"ssh_agent",
            "agentProvider":"custom","hasAgentKeyFilter":true,"hasAgentSocket":true,
        }))
        .unwrap();
        let mut form = Fields {
            editing: Some(&saved),
            agent: SshAgentProvider::Custom,
            ..draft(SshAuthType::SshAgent)
        };
        let rename = form.payload(false, 8).unwrap();
        assert_eq!(rename["id"], "fixture");
        assert!(rename.get("agentPublicKey").is_none() && rename.get("agentSocketPath").is_none());
        form.clear_filter = true;
        assert_eq!(form.payload(false, 8).unwrap()["agentPublicKey"], "");
        form.editing = None;
        assert!(matches!(form.payload(false, 8), Err("invalid_socket")));
        form.path = "/local-socket";
        assert_eq!(form.payload(false, 8).unwrap()["agentProvider"], "custom");
    }

    #[test]
    fn closing_an_inspection_ignores_a_late_reply_but_keeps_queued_writes() {
        let mut state = State {
            pending_token: Some((4, PendingKind::InspectKey)),
            ..Default::default()
        };
        state.close_page();
        assert!(!state.busy());
        state.pending_token = Some((5, PendingKind::Mutate));
        state.close_page();
        assert!(state.busy());
    }
}
