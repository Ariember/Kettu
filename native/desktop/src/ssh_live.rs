//! Live Managed SSH Servers settings state and host service bridge for GPUI `--live` mode.
//! Bound strictly to the local host `ssh` service; never auto-probes, auto-connects, reads
//! arbitrary private keys, or falls back to plaintext secret storage.
mod batch;
mod credentials;
mod view;
use credentials::CredentialDraft;

use std::collections::BTreeSet;

use gpui::{AppContext as _, Context, Entity, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SshTier {
    Standard,
    Production,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SshSignIn {
    SshConfig,
    Credential,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SshAuthType {
    ManagedKey,
    ManagedPassword,
    KeyFile,
    SshAgent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SshAgentProvider {
    #[serde(rename = "1password")]
    OnePassword,
    System,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyReview {
    algorithm: String,
    fingerprint: String,
    expected: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct TrustedKey {
    algorithm: String,
    fingerprint: String,
    source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshServer {
    pub(crate) id: String,
    pub(crate) alias: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) groups: Vec<String>,
    #[serde(default)]
    pub(crate) tier: Option<SshTier>,
    #[serde(default)]
    pub(crate) note: String,
    pub(crate) sign_in: SshSignIn,
    #[serde(default)]
    pub(crate) proxy_jump: Option<String>,
    #[serde(default)]
    pub(crate) jump_server_id: Option<String>,
    #[serde(default)]
    pub(crate) source: Option<String>,
    #[serde(default)]
    pub(crate) credential_id: Option<String>,
    #[serde(default)]
    pub(crate) credential_name: Option<String>,
    #[serde(default)]
    pub(crate) has_host_key: bool,
    #[serde(default)]
    key_review: Option<KeyReview>,
    #[serde(default)]
    trusted_key: Option<TrustedKey>,
    #[serde(default)]
    checked_at: Option<i64>,
    #[serde(default)]
    remote_os: Option<String>,
    #[serde(default)]
    pub(crate) check_status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshCredential {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) auth_type: SshAuthType,
    #[serde(default)]
    pub(crate) key_algorithm: Option<String>,
    #[serde(default)]
    pub(crate) agent_provider: Option<SshAgentProvider>,
    #[serde(default)]
    pub(crate) has_agent_socket: bool,
    #[serde(default)]
    pub(crate) has_agent_key_filter: bool,
    #[serde(default)]
    pub(crate) has_passphrase: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshAuditEntry {
    pub(crate) timestamp: i64,
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) servers: Vec<String>,
    pub(crate) ok: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) encrypted_secrets: bool,
    #[serde(default)]
    pub(crate) servers: Vec<SshServer>,
    #[serde(default)]
    pub(crate) credentials: Vec<SshCredential>,
    #[serde(default)]
    pub(crate) audit: Vec<SshAuditEntry>,
    #[serde(default)]
    pub(crate) active_leases: Option<usize>,
    #[serde(default)]
    pub(crate) active_forwards: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportCandidate {
    pub(crate) alias: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) jump_alias: Option<String>,
    #[serde(default)]
    pub(crate) git_only: bool,
    #[serde(default)]
    pub(crate) already_added: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverResponse {
    import_token: String,
    revision: u64,
    #[serde(default)]
    candidates: Vec<ImportCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImportBatch {
    pub(crate) token: String,
    pub(crate) revision: u64,
    pub(crate) candidates: Vec<ImportCandidate>,
    pub(crate) selected: BTreeSet<String>,
    pub(crate) tier: SshTier,
    pub(crate) confirming: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConfirmAction {
    ToggleEnabled(bool),
    DeleteServer(String),
    DeleteCredential(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ServerFormMode {
    Add,
    Edit(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServerDraft {
    pub(crate) mode: ServerFormMode,
    pub(crate) from_config: bool,
    pub(crate) jump_server_id: Option<String>,
    pub(crate) tier: SshTier,
    pub(crate) sign_in: SshSignIn,
    pub(crate) credential_id: Option<String>,
    pub(crate) confirming: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Discover,
    OpenConfig,
    InspectKey,
    Mutate,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) loading: bool,
    pub(crate) load_error: Option<String>,
    pub(crate) notice: Option<(bool, String)>,
    pub(crate) confirm: Option<ConfirmAction>,
    pub(crate) import_batch: Option<ImportBatch>,
    config_open: bool,
    csv: Option<batch::Csv>,
    pub(crate) server_draft: Option<ServerDraft>,
    cred_draft: Option<CredentialDraft>,
    pub(crate) form_error: Option<String>,
    filter_input: Option<Entity<InputState>>,
    filter_subscription: Option<Subscription>,
    filter_group: Option<String>,
    only_needs_attention: bool,
    dismissed_keys: BTreeSet<String>,
    filter_action: usize,
    visible_items: usize,
    pending_token: Option<(u32, PendingKind)>,
    // Server and group fields. Credential inputs live only for their form.
    group_input: Option<Entity<InputState>>,
    pub(crate) alias_input: Option<Entity<InputState>>,
    pub(crate) host_input: Option<Entity<InputState>>,
    pub(crate) port_input: Option<Entity<InputState>>,
    pub(crate) user_input: Option<Entity<InputState>>,
    pub(crate) note_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
}

impl State {
    pub(crate) fn close_page(&mut self) {
        self.clear_transient();
        if matches!(
            self.pending_token,
            Some((
                _,
                PendingKind::Discover | PendingKind::InspectKey | PendingKind::OpenConfig
            ))
        ) {
            self.pending_token = None;
        }
        self.close_add();
        self.cred_draft = None;
        self.filter_input = None;
        self.filter_subscription = None;
        self.filter_group = None;
        self.only_needs_attention = false;
        self.dismissed_keys.clear();
        self.filter_action = 0;
        self.visible_items = 0;
        self.subscriptions.clear();
        self.alias_input = None;
        self.host_input = None;
        self.port_input = None;
        self.user_input = None;
        self.note_input = None;
        self.group_input = None;
    }

    pub(crate) fn busy(&self) -> bool {
        self.loading || self.pending_token.is_some()
    }

    pub(crate) fn clear_transient(&mut self) {
        self.confirm = None;
        self.form_error = None;
    }

    fn apply_snapshot(&mut self, next: Snapshot) {
        let rev_changed = self
            .snapshot
            .as_ref()
            .is_some_and(|prev| prev.revision != next.revision);
        if rev_changed {
            self.dismissed_keys.clear();
            self.confirm = None;
            if let Some(draft) = &mut self.server_draft {
                draft.confirming = false;
            }
            self.close_credential_form();
            self.csv = None;
            if self
                .import_batch
                .as_ref()
                .is_some_and(|b| b.revision != next.revision)
            {
                self.import_batch = None;
            }
        }
        self.snapshot = Some(next);
        self.load_error = None;
    }
}

fn valid_group(group: &str) -> bool {
    group.len() <= 48
        && group
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn validate_server_fields(
    alias: &str,
    host: &str,
    port_raw: &str,
    username: &str,
) -> Result<(String, String, u16, String), &'static str> {
    let alias = alias.trim();
    if alias.is_empty()
        || alias.len() > 64
        || !alias.as_bytes()[0].is_ascii_alphanumeric()
        || !alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err("invalid_alias");
    }
    let host = host.trim();
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err("invalid_host");
    }
    let port_trim = port_raw.trim();
    let port = if port_trim.is_empty() {
        22u16
    } else {
        let parsed = port_trim.parse::<u16>().map_err(|_| "invalid_port")?;
        if parsed == 0 {
            return Err("invalid_port");
        }
        parsed
    };
    let username = username.trim();
    if username.is_empty()
        || username.len() > 64
        || username.starts_with('-')
        || username
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '@' | '/' | '\\'))
    {
        return Err("invalid_username");
    }
    Ok((alias.to_owned(), host.to_owned(), port, username.to_owned()))
}

pub(crate) fn safe_error_text(code: &str, t: Theme) -> &'static str {
    match code {
        "operation_restricted" => t.tr(
            "Managed SSH is unavailable or requires system encryption.",
            "托管 SSH 不可用，或当前操作需要系统加密存储。",
        ),
        "conflict" => t.tr(
            "SSH settings changed or alias already exists. Refresh and retry.",
            "SSH 设置已变更或服务器别名重复，请刷新后重试。",
        ),
        "not_found" => t.tr(
            "Selected SSH item no longer exists.",
            "所选 SSH 项已不存在。",
        ),
        "config_unavailable" => t.tr(
            "The SSH configuration file could not be verified or opened.",
            "无法验证或打开 SSH 配置文件。",
        ),
        "invalid_alias" => t.tr(
            "Alias must start with ASCII letter/digit (a-z, 0-9, ., _, -).",
            "别名须以 ASCII 字母或数字开头，仅允许字母、数字、.、_、-。",
        ),
        "invalid_host" => t.tr(
            "Enter a valid hostname or IP address.",
            "请输入有效的主机名或 IP。",
        ),
        "invalid_port" => t.tr(
            "Port must be between 1 and 65535.",
            "端口必须在 1 到 65535 之间。",
        ),
        "invalid_username" => t.tr("Enter a valid SSH username.", "请输入有效的 SSH 用户名。"),
        "invalid_cred_name" => t.tr("Enter a credential name.", "请输入凭据名称。"),
        "invalid_group" => t.tr(
            "Use up to 48 letters, numbers, dots, underscores or hyphens in a group name.",
            "分组名仅支持英文字母、数字、点、下划线或连字符，最多 48 个字符。",
        ),
        "invalid_key" => t.tr(
            "Choose a valid local OpenSSH or PEM private key (up to 64 KB) and check the passphrase.",
            "请选择有效的本机 OpenSSH 或 PEM 私钥（最多 64 KB），并检查口令。",
        ),
        "invalid_socket" => t.tr(
            "Enter a local SSH Agent socket path or a Windows named pipe.",
            "请输入本机 SSH Agent 套接字路径或 Windows 命名管道。",
        ),
        "invalid_secret" => t.tr(
            "Enter a password without line breaks.",
            "请输入不含换行的密码。",
        ),
        "invalid_request" => t.tr("Check the entered SSH fields.", "请检查输入的 SSH 字段。"),
        _ => t.tr(
            "SSH request failed. Existing data was not overwritten.",
            "SSH 操作失败，已有配置未被覆盖。",
        ),
    }
}

impl Workbench {
    pub(crate) fn handle_ssh_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::settings::{SectionId, SubPage};
        if self.settings.section != SectionId::Devtools
            || self.settings.open_menu.is_some()
            || self.settings.host_picker_open
        {
            return false;
        }
        let ssh = &mut self.live_ssh;
        if ssh.csv.as_ref().is_some_and(|draft| {
            draft.input.read(cx).focus_handle(cx).is_focused(window)
                && draft.input.read(cx).is_composing()
        }) {
            return true;
        }
        if [
            &ssh.alias_input,
            &ssh.host_input,
            &ssh.port_input,
            &ssh.user_input,
            &ssh.note_input,
            &ssh.group_input,
            &ssh.filter_input,
        ]
        .into_iter()
        .flatten()
        .chain(ssh.cred_draft.iter().flat_map(CredentialDraft::fields))
        .any(|input| {
            input.read(cx).focus_handle(cx).is_focused(window) && input.read(cx).is_composing()
        }) {
            return true;
        }
        if ssh.confirm.take().is_some() {
            cx.notify();
            return true;
        }
        if !matches!(
            self.settings.subpage,
            Some(SubPage::SshServers | SubPage::SshCredentials | SubPage::SshAudit)
        ) {
            return false;
        }
        let had_form =
            ssh.add_tab().is_some() || ssh.server_draft.is_some() || ssh.cred_draft.is_some();
        ssh.close_page();
        if had_form {
            cx.notify();
        }
        had_form
    }

    fn local_ssh_available(&self) -> bool {
        self.live.is_some()
            && self.services_ready()
            && self.settings.host_scope.is_none()
            && !self.is_remote_workspace()
    }

    pub(crate) fn ensure_ssh_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live_ssh.snapshot.is_none()
            && self.live_ssh.load_error.is_none()
            && !self.live_ssh.busy()
            && self.local_ssh_available()
        {
            self.load_live_ssh(cx);
        }
    }

    pub(crate) fn load_live_ssh(&mut self, cx: &mut Context<Self>) {
        if self.live_ssh.busy() || !self.local_ssh_available() {
            return;
        }
        let action = if self.live_ssh.snapshot.is_some() {
            "refresh"
        } else {
            "get"
        };
        if let Some(tok) = self.send_service("ssh", 0, json!({ "action": action }), cx) {
            self.live_ssh.loading = true;
            self.live_ssh.load_error = None;
            self.live_ssh.pending_token = Some((tok, PendingKind::Load));
            cx.notify();
        }
    }

    fn open_saved_ssh_config(&mut self, id: &str, revision: u64, cx: &mut Context<Self>) {
        if self.live_ssh.busy() || !self.local_ssh_available() {
            return;
        }
        let Some(ServerDraft {
            mode: ServerFormMode::Edit(edit),
            from_config: true,
            ..
        }) = self.live_ssh.server_draft.as_ref()
        else {
            return;
        };
        if edit != id
            || self
                .live_ssh
                .snapshot
                .as_ref()
                .is_none_or(|s| s.revision != revision)
        {
            self.live_ssh.form_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        let request = json!({"action":"openConfig","serverId":id,"expectedRevision":revision,"confirmed":true});
        self.live_ssh.form_error = None;
        if let Some(token) = self.send_service("ssh", 0, request, cx) {
            self.live_ssh.pending_token = Some((token, PendingKind::OpenConfig));
        } else {
            self.live_ssh.form_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn discover_ssh_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_ssh.busy() || !self.local_ssh_available() {
            return;
        }
        self.ensure_ssh_inputs(window, cx);
        if let Some(input) = &self.live_ssh.group_input {
            input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
        self.live_ssh.clear_transient();
        self.live_ssh.notice = None;
        if let Some(tok) = self.send_service("ssh", 0, json!({ "action": "discoverConfig" }), cx) {
            self.live_ssh.pending_token = Some((tok, PendingKind::Discover));
            cx.notify();
        }
    }

    pub(crate) fn confirm_toggle_ssh_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        self.dispatch_ssh_mutation(
            json!({
                "action": "setEnabled",
                "enabled": enabled,
                "confirmed": true,
                "expectedRevision": rev,
            }),
            cx,
        );
    }

    pub(crate) fn confirm_import_ssh_config(&mut self, cx: &mut Context<Self>) {
        let Some(batch) = self.live_ssh.import_batch.as_ref() else {
            return;
        };
        let group = self
            .live_ssh
            .group_input
            .as_ref()
            .map_or_else(String::new, |input| {
                input.read(cx).value().trim().to_owned()
            });
        if !valid_group(&group) {
            self.live_ssh.form_error = Some("invalid_group".to_owned());
            cx.notify();
            return;
        }
        if !batch.confirming {
            return;
        }
        if batch.selected.is_empty() {
            self.live_ssh.form_error = Some("invalid_request".to_owned());
            cx.notify();
            return;
        }
        let aliases: Vec<String> = batch.selected.iter().cloned().collect();
        let tier = match batch.tier {
            SshTier::Standard => "standard",
            SshTier::Production => "production",
        };
        let payload = json!({
            "action": "importConfig",
            "importToken": batch.token,
            "aliases": aliases,
            "group":group,
            "tier": tier,
            "confirmed": true,
            "expectedRevision": batch.revision,
        });
        self.dispatch_ssh_mutation(payload, cx);
    }

    pub(crate) fn confirm_delete_ssh_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        self.dispatch_ssh_mutation(
            json!({
                "action": "deleteServer",
                "serverId": server_id,
                "confirmed": true,
                "expectedRevision": rev,
            }),
            cx,
        );
    }

    pub(crate) fn confirm_delete_ssh_credential(&mut self, cred_id: &str, cx: &mut Context<Self>) {
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        self.dispatch_ssh_mutation(
            json!({
                "action": "deleteCredential",
                "credentialId": cred_id,
                "confirmed": true,
                "expectedRevision": rev,
            }),
            cx,
        );
    }

    pub(crate) fn open_ssh_server_form(
        &mut self,
        editing: Option<&SshServer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.local_ssh_available() || self.live_ssh.busy() {
            return;
        }
        self.ensure_ssh_inputs(window, cx);
        let group = editing
            .and_then(|s| s.groups.first())
            .cloned()
            .unwrap_or_default();
        let from_config = editing.is_some_and(|s| s.source.as_deref() == Some("ssh_config"));
        let jump_server_id = editing.and_then(|s| s.jump_server_id.clone());
        if let Some(input) = &self.live_ssh.group_input {
            input.update(cx, |s, cx| s.set_value(group, window, cx));
        }
        self.live_ssh.clear_transient();
        self.live_ssh.cred_draft = None;
        self.live_ssh.close_add();
        let (mode, alias, host, port, user, note, tier, sign_in, cred_id) = match editing {
            Some(s) => (
                ServerFormMode::Edit(s.id.clone()),
                s.alias.clone(),
                s.host.clone(),
                s.port.to_string(),
                s.username.clone(),
                s.note.clone(),
                s.tier.unwrap_or(SshTier::Standard),
                s.sign_in,
                s.credential_id.clone(),
            ),
            None => (
                ServerFormMode::Add,
                String::new(),
                String::new(),
                "22".to_owned(),
                String::new(),
                String::new(),
                SshTier::Standard,
                SshSignIn::Credential,
                None,
            ),
        };
        if let Some(ent) = &self.live_ssh.alias_input {
            ent.update(cx, |s, cx| s.set_value(alias, window, cx));
        }
        if let Some(ent) = &self.live_ssh.host_input {
            ent.update(cx, |s, cx| s.set_value(host, window, cx));
        }
        if let Some(ent) = &self.live_ssh.port_input {
            ent.update(cx, |s, cx| s.set_value(port, window, cx));
        }
        if let Some(ent) = &self.live_ssh.user_input {
            ent.update(cx, |s, cx| s.set_value(user, window, cx));
        }
        if let Some(ent) = &self.live_ssh.note_input {
            ent.update(cx, |s, cx| s.set_value(note, window, cx));
        }
        self.live_ssh.server_draft = Some(ServerDraft {
            mode,
            from_config,
            jump_server_id,
            tier,
            sign_in,
            credential_id: cred_id,
            confirming: false,
        });
        cx.notify();
    }

    pub(crate) fn submit_ssh_server_form(&mut self, cx: &mut Context<Self>) {
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        let Some(draft) = self.live_ssh.server_draft.clone() else {
            return;
        };
        if !self.local_ssh_available()
            || self.live_ssh.busy()
            || [
                &self.live_ssh.alias_input,
                &self.live_ssh.host_input,
                &self.live_ssh.user_input,
                &self.live_ssh.port_input,
                &self.live_ssh.note_input,
                &self.live_ssh.group_input,
            ]
            .into_iter()
            .flatten()
            .any(|ent| ent.read(cx).is_composing())
        {
            return;
        }
        let group = self
            .live_ssh
            .group_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().trim().to_owned());
        if !valid_group(&group) {
            self.live_ssh.form_error = Some("invalid_group".to_owned());
            if let Some(d) = self.live_ssh.server_draft.as_mut() {
                d.confirming = false
            }
            cx.notify();
            return;
        }
        let alias = self
            .live_ssh
            .alias_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        let host = self
            .live_ssh
            .host_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        let port_raw = self
            .live_ssh
            .port_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        let user = self
            .live_ssh
            .user_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        let note = self
            .live_ssh
            .note_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());

        let (alias, host, port, username) =
            match validate_server_fields(&alias, &host, &port_raw, &user) {
                Ok(valid) => valid,
                Err(code) => {
                    self.live_ssh.form_error = Some(code.to_owned());
                    if let Some(d) = self.live_ssh.server_draft.as_mut() {
                        d.confirming = false;
                    }
                    cx.notify();
                    return;
                }
            };

        if !draft.confirming {
            self.live_ssh.form_error = None;
            if let Some(d) = self.live_ssh.server_draft.as_mut() {
                d.confirming = true;
            }
            cx.notify();
            return;
        }

        let tier = match draft.tier {
            SshTier::Standard => "standard",
            SshTier::Production => "production",
        };
        let sign_in = match draft.sign_in {
            SshSignIn::SshConfig => "ssh_config",
            SshSignIn::Credential => "credential",
        };
        let mut payload = json!({
            "action": "upsertServer",
            "alias": alias,
            "host": host,
            "port": port,
            "username": username,
            "tier": tier,
            "note": note.trim(),
            "group":group,
            "jumpServerId":draft.jump_server_id,
            "signIn": sign_in,
            "credentialId": if draft.sign_in == SshSignIn::Credential { draft.credential_id } else { None },
            "confirmed": true,
            "expectedRevision": rev,
        });
        if let ServerFormMode::Edit(id) = draft.mode {
            payload["id"] = json!(id);
        }
        self.dispatch_ssh_mutation(payload, cx);
    }

    fn dispatch_ssh_mutation(&mut self, payload: Value, cx: &mut Context<Self>) {
        if self.live_ssh.busy() || !self.local_ssh_available() {
            return;
        }
        self.live_ssh.form_error = None;
        self.live_ssh.notice = None;
        if let Some(tok) = self.send_service("ssh", 0, payload, cx) {
            self.live_ssh.pending_token = Some((tok, PendingKind::Mutate));
            cx.notify();
        }
    }

    fn ensure_ssh_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_ssh.alias_input.is_some() {
            return;
        }
        let t = self.theme;
        let mut make = |ph: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_ssh.form_error = None;
                    if let Some(draft) = &mut this.live_ssh.server_draft {
                        draft.confirming = false;
                    }
                    if let Some(batch) = &mut this.live_ssh.import_batch {
                        batch.confirming = false;
                    }
                    cx.notify();
                } else if matches!(event, InputEvent::PressEnter { .. })
                    && !state.read(cx).is_composing()
                {
                    this.submit_ssh_server_form(cx);
                }
            });
            self.live_ssh.subscriptions.push(sub);
            input
        };
        self.live_ssh.alias_input = Some(make("prod-api"));
        self.live_ssh.host_input = Some(make(
            t.tr("10.0.0.10 or host.example", "10.0.0.10 或主机域名"),
        ));
        self.live_ssh.user_input = Some(make("deploy"));
        self.live_ssh.port_input = Some(make("22"));
        self.live_ssh.note_input = Some(make(t.setting("sshServers.fields.notePlaceholder")));
        self.live_ssh.group_input = Some(make("production"));
    }

    pub(crate) fn receive_ssh(
        &mut self,
        _id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_ssh.receive_csv(token, &result) {
            cx.notify();
            return;
        }
        let Some((expected, kind)) = self.live_ssh.pending_token else {
            return;
        };
        if token != expected {
            return;
        }
        self.live_ssh.pending_token = None;
        self.live_ssh.loading = false;

        match (kind, result) {
            (PendingKind::Load, Ok(val)) => match serde_json::from_value::<Snapshot>(val) {
                Ok(snap) => self.live_ssh.apply_snapshot(snap),
                Err(_) => self.live_ssh.load_error = Some("request_failed".to_owned()),
            },
            (PendingKind::Load, Err(code)) => {
                self.live_ssh.load_error = Some(code);
            }
            (PendingKind::Discover, Ok(val)) => {
                match serde_json::from_value::<DiscoverResponse>(val) {
                    Ok(resp) => {
                        let selected = resp
                            .candidates
                            .iter()
                            .filter(|c| !c.already_added && !c.git_only)
                            .map(|c| c.alias.clone())
                            .collect();
                        self.live_ssh.import_batch = Some(ImportBatch {
                            token: resp.import_token,
                            revision: resp.revision,
                            candidates: resp.candidates,
                            selected,
                            tier: SshTier::Standard,
                            confirming: false,
                        });
                        self.live_ssh.server_draft = None;
                        self.live_ssh.cred_draft = None;
                    }
                    Err(_) => {
                        self.live_ssh.notice = Some((false, "request_failed".to_owned()));
                    }
                }
            }
            (PendingKind::Discover, Err(code)) => {
                self.live_ssh.notice = Some((false, code));
            }
            (PendingKind::OpenConfig, result) => match result {
                Ok(data) if data["result"] == "opened" => {},
                Ok(data) if data["result"] == "revealed" => self.notice(
                    self.theme.tr("No text editor was available. Showing the SSH config file in the file manager.",
                    "没有可用的文本编辑器，已在文件管理器中显示 SSH 配置文件。"), cx),
                Err(code) if code=="conflict" || code=="not_found" => self.live_ssh.form_error = Some(code),
                _ => self.live_ssh.form_error = Some("config_unavailable".to_owned()),
            },
            (PendingKind::InspectKey, result) => self.live_ssh.receive_key_inspection(result, cx),
            (PendingKind::Mutate, Ok(val)) => match serde_json::from_value::<Snapshot>(val) {
                Ok(snap) => {
                    self.live_ssh.apply_snapshot(snap);
                    self.live_ssh.confirm = None;
                    self.live_ssh.close_add();
                    self.live_ssh.cred_draft = None;
                    self.live_ssh.form_error = None;
                    self.live_ssh.notice = Some((true, "saved".to_owned()));
                }
                Err(_) => {
                    self.live_ssh.notice = Some((false, "request_failed".to_owned()));
                }
            },
            (PendingKind::Mutate, Err(code)) => {
                self.live_ssh.confirm = None;
                self.live_ssh.notice = Some((false, code));
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_snapshot_and_minimal_audit_entries() {
        let raw = json!({
            "revision": 3,
            "enabled": true,
            "encryptedSecrets": true,
            "plainTextSecrets": false,
            "servers": [{
                "id": "srv-1",
                "alias": "prod-api",
                "host": "10.0.0.10",
                "port": 2222,
                "username": "deploy",
                "tier": "production",
                "note": "edge",
                "signIn": "ssh_config",
                "hasHostKey": false
            }],
            "credentials": [{
                "id": "cred-1",
                "name": "System Agent",
                "authType": "ssh_agent",
                "agentProvider": "system"
            }],
            "audit": [{
                "id": "aud-1",
                "timestamp": 1700000000000i64,
                "action": "exec",
                "servers": ["prod-api"],
                "ok": true
            }],
            "activeLeases": 2,
            "activeForwards": 1
        });
        let snap: Snapshot = serde_json::from_value(raw).unwrap();
        assert_eq!(snap.revision, 3);
        assert!(snap.enabled);
        assert!(snap.encrypted_secrets);
        assert_eq!(snap.servers.len(), 1);
        assert_eq!(snap.credentials.len(), 1);
        assert_eq!(snap.audit.len(), 1);
        assert_eq!(snap.audit[0].servers, vec!["prod-api"]);
        assert_eq!(snap.active_leases, Some(2));
        assert_eq!(snap.active_forwards, Some(1));
    }

    #[test]
    fn validates_server_fields_and_clears_stale_confirm_on_revision_change() {
        assert!(validate_server_fields("prod-1", "10.0.0.1", "22", "deploy").is_ok());
        assert_eq!(
            validate_server_fields("-bad", "10.0.0.1", "22", "deploy"),
            Err("invalid_alias")
        );
        assert_eq!(
            validate_server_fields("ok", "-bad", "22", "deploy"),
            Err("invalid_host")
        );
        assert_eq!(
            validate_server_fields("ok", "10.0.0.1", "0", "deploy"),
            Err("invalid_port")
        );
        assert_eq!(
            validate_server_fields("ok", "10.0.0.1", "22", "bad user"),
            Err("invalid_username")
        );

        let mut st = State::default();
        let base = Snapshot {
            revision: 1,
            enabled: false,
            encrypted_secrets: false,
            servers: vec![],
            credentials: vec![],
            audit: vec![],
            active_leases: None,
            active_forwards: None,
        };
        st.apply_snapshot(base.clone());
        st.confirm = Some(ConfirmAction::ToggleEnabled(true));
        let mut next = base;
        next.revision = 2;
        st.apply_snapshot(next);
        assert!(st.confirm.is_none());
    }
}
