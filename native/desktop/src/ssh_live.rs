//! Live Managed SSH Servers settings state and host service bridge for GPUI `--live` mode.
//! Bound strictly to the local host `ssh` service; never auto-probes, auto-connects, reads
//! arbitrary private keys, or falls back to plaintext secret storage.
mod address;
mod batch;
mod credentials;
mod inline_login;
mod sign_in;
mod view;
use credentials::CredentialDraft;

use std::collections::{BTreeSet, HashMap};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SyncCredentialIssue {
    WaitingCredential,
    SourceConflict,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshServer {
    pub(crate) id: String,
    pub(crate) alias: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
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
    sync_credential_issue: Option<SyncCredentialIssue>,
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
    remote_os_label: Option<String>,
    #[serde(default)]
    pub(crate) check_status: Option<String>,
    #[serde(default)]
    pub(crate) error_code: Option<String>,
    #[serde(default)]
    pub(crate) auth_reason: Option<String>,
    #[serde(default)]
    pub(crate) unreachable_cause: Option<String>,
    #[serde(default)]
    pub(crate) last_error: Option<String>,
    #[serde(default)]
    pub(crate) latency_ms: Option<i64>,
}

impl SshServer {
    fn login_issue(&self) -> Option<SyncCredentialIssue> {
        if self.sign_in == SshSignIn::Credential && self.credential_id.is_none() {
            self.sync_credential_issue
        } else {
            None
        }
    }

    pub(crate) fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.alias)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshLease {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) agent_name: String,
    #[serde(default)]
    pub(crate) server_ids: Vec<String>,
    #[serde(default)]
    pub(crate) server_aliases: Vec<String>,
    #[serde(default)]
    pub(crate) level: String,
    #[serde(default)]
    pub(crate) expires_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SshForward {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) server_alias: String,
    #[serde(default)]
    pub(crate) local_host: String,
    #[serde(default)]
    pub(crate) local_port: u16,
    #[serde(default)]
    pub(crate) remote_host: String,
    #[serde(default)]
    pub(crate) remote_port: u16,
    #[serde(default)]
    pub(crate) preview_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocalKeyFile {
    pub(crate) path: String,
    pub(crate) display_path: String,
    #[serde(default)]
    pub(crate) algorithm: Option<String>,
    #[serde(default)]
    pub(crate) encrypted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentKeyInfo {
    pub(crate) algorithm: String,
    pub(crate) fingerprint: String,
    #[serde(default)]
    pub(crate) comment: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AgentKeysState {
    Loading,
    Ok(Vec<AgentKeyInfo>),
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DraftProbePhase {
    Connecting,
    HostKey {
        algorithm: String,
        fingerprint: String,
    },
    Mismatch {
        expected: Option<String>,
        received: Option<String>,
        algorithm: Option<String>,
    },
    Problem {
        unreachable: bool,
        auth_failed: bool,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraftTarget {
    host: String,
    port: u16,
    username: String,
    jump_server_id: Option<String>,
    credential_id: Option<String>,
    mode: inline_login::InlineLoginMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraftProbeState {
    target: DraftTarget,
    pub(crate) request_id: String,
    pub(crate) token: Option<u32>,
    pub(crate) phase: DraftProbePhase,
    pub(crate) trusted_key: Option<(String, String)>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftProbeResponse {
    status: String,
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    fingerprint: Option<String>,
    #[serde(default)]
    expected_fingerprint: Option<String>,
    #[serde(default)]
    error_code: Option<String>,
    #[serde(default)]
    error: Option<String>,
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
    key_fingerprint: Option<String>,
    #[serde(default)]
    key_file_name: Option<String>,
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
    pub(crate) leases: Vec<SshLease>,
    #[serde(default)]
    pub(crate) forwards: Vec<SshForward>,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeleteTarget {
    Server(String),
    Selected,
    Credential(String),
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
    pub(crate) confirm: Option<DeleteTarget>,
    pub(crate) import_batch: Option<ImportBatch>,
    config_open: bool,
    csv: Option<batch::Csv>,
    pub(crate) server_draft: Option<ServerDraft>,
    pub(crate) inline_login: Option<inline_login::InlineLoginDraft>,
    pub(crate) quick_password: Option<inline_login::QuickPasswordDraft>,
    pub(crate) split_note: Option<String>,
    host_length: usize,
    host_touched: bool,
    more_open: bool,
    key_files_error: bool,
    trusted_draft_key: Option<(DraftTarget, String, String)>,
    pub(crate) select_mode: bool,
    pub(crate) selected_ids: BTreeSet<String>,
    pub(crate) bulk_group_input: Option<Entity<InputState>>,
    cred_draft: Option<CredentialDraft>,
    pub(crate) form_error: Option<String>,
    filter_input: Option<Entity<InputState>>,
    filter_subscription: Option<Subscription>,
    filter_group: Option<String>,
    only_needs_attention: bool,
    dismissed_keys: BTreeSet<String>,
    expanded_errors: BTreeSet<String>,
    checking_ids: BTreeSet<String>,
    probe_tokens: HashMap<u32, Vec<String>>,
    pub(crate) draft_probe: Option<DraftProbeState>,
    draft_probe_seq: u64,
    reprobe_after_mutate: Option<Vec<String>>,
    pub(crate) key_files: Option<Vec<LocalKeyFile>>,
    pub(crate) key_files_loading: bool,
    key_files_token: Option<u32>,
    pub(crate) agent_keys: Option<AgentKeysState>,
    agent_keys_token: Option<u32>,
    pub(crate) sign_in: sign_in::SignInState,
    filter_action: usize,
    visible_items: usize,
    pending_token: Option<(u32, PendingKind)>,
    // Server and group fields. Credential inputs live only for their form.
    group_input: Option<Entity<InputState>>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) alias_input: Option<Entity<InputState>>,
    pub(crate) host_input: Option<Entity<InputState>>,
    pub(crate) port_input: Option<Entity<InputState>>,
    pub(crate) user_input: Option<Entity<InputState>>,
    pub(crate) note_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
}

impl State {
    fn form_composing(&self, cx: &Context<Workbench>) -> bool {
        [
            &self.name_input,
            &self.alias_input,
            &self.host_input,
            &self.user_input,
            &self.port_input,
            &self.note_input,
            &self.group_input,
        ]
        .into_iter()
        .flatten()
        .any(|ent| ent.read(cx).is_composing())
            || self
                .inline_login
                .as_ref()
                .is_some_and(|login| login.composing(cx))
    }

    fn probe_target(&self, cx: &Context<Workbench>) -> Result<DraftTarget, &'static str> {
        let draft = self.server_draft.as_ref().ok_or("invalid_request")?;
        let login = self.inline_login.as_ref().ok_or("invalid_request")?;
        if draft.mode != ServerFormMode::Add || draft.sign_in != SshSignIn::Credential {
            return Err("invalid_request");
        }
        let field = |input: &Option<Entity<InputState>>| {
            input
                .as_ref()
                .map(|e| e.read(cx).value().trim().to_owned())
                .unwrap_or_default()
        };
        let alias = field(&self.alias_input);
        let (_, host, port, username) = validate_server_fields(
            if alias.is_empty() { "server" } else { &alias },
            &field(&self.host_input),
            &field(&self.port_input),
            &field(&self.user_input),
        )?;
        Ok(DraftTarget {
            host,
            port,
            username,
            jump_server_id: draft.jump_server_id.clone(),
            credential_id: draft.credential_id.clone(),
            mode: login.mode,
        })
    }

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
        self.inline_login = None;
        self.quick_password = None;
        self.split_note = None;
        self.trusted_draft_key = None;
        self.select_mode = false;
        self.selected_ids.clear();
        self.bulk_group_input = None;
        self.cred_draft = None;
        self.draft_probe = None;
        self.key_files_token = None;
        self.key_files_loading = false;
        self.agent_keys_token = None;
        self.agent_keys = None;
        self.filter_input = None;
        self.filter_subscription = None;
        self.filter_group = None;
        self.only_needs_attention = false;
        self.dismissed_keys.clear();
        self.expanded_errors.clear();
        self.filter_action = 0;
        self.visible_items = 0;
        self.subscriptions.clear();
        self.name_input = None;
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
        if self
            .snapshot
            .as_ref()
            .is_some_and(|prev| next.revision < prev.revision)
        {
            return;
        }
        let rev_changed = self
            .snapshot
            .as_ref()
            .is_some_and(|prev| prev.revision != next.revision);
        if rev_changed {
            self.dismissed_keys.clear();
            self.confirm = None;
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
        let valid_ids: BTreeSet<&str> = next.servers.iter().map(|s| s.id.as_str()).collect();
        if self
            .server_draft
            .as_ref()
            .and_then(ServerDraft::editing_id)
            .is_some_and(|id| !valid_ids.contains(id))
        {
            self.close_add();
            self.notice = Some((false, "not_found".into()));
        }
        if self
            .quick_password
            .as_ref()
            .is_some_and(|qp| !valid_ids.contains(qp.server_id.as_str()))
        {
            self.quick_password = None;
            self.notice = Some((false, "not_found".into()));
        }
        self.selected_ids
            .retain(|id| valid_ids.contains(id.as_str()));
        if self.selected_ids.is_empty() && rev_changed {
            self.select_mode = false;
        }
        self.snapshot = Some(next);
        self.load_error = None;
    }
}

fn valid_group(group: &str) -> bool {
    address::valid_label(group, true)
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
    if address::has_scheme(host) {
        return Err("scheme_address");
    }
    if !address::valid_host(host) {
        return Err("invalid_host");
    }
    let port_trim = port_raw.trim();
    let port = if port_trim.is_empty() {
        22
    } else {
        address::parse_port(port_trim).ok_or("invalid_port")?
    };
    let username = username.trim();
    if !address::valid_label(username, false) {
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
        "scheme_address" => t.setting("sshServers.addDialog.schemeAddress"),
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
            "分组名仅支持文字、数字、点、下划线或连字符，最多 48 个字符。",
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
        if self.live_ssh.sign_in.current().is_some() {
            if self.live_ssh.sign_in.is_composing(window, cx) {
                return true;
            }
            self.answer_ssh_sign_in(true, window, cx);
            return true;
        }
        use crate::settings::SectionId;
        if self.settings.section != SectionId::SshServers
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
            &ssh.name_input,
            &ssh.alias_input,
            &ssh.host_input,
            &ssh.port_input,
            &ssh.user_input,
            &ssh.note_input,
            &ssh.group_input,
            &ssh.bulk_group_input,
            &ssh.filter_input,
        ]
        .into_iter()
        .flatten()
        .chain(ssh.cred_draft.iter().flat_map(CredentialDraft::fields))
        .chain(ssh.quick_password.iter().map(|qp| &qp.password))
        .any(|input| {
            input.read(cx).focus_handle(cx).is_focused(window) && input.read(cx).is_composing()
        }) || ssh
            .inline_login
            .as_ref()
            .is_some_and(|l| l.is_composing(window, cx))
        {
            return true;
        }
        if ssh.quick_password.take().is_some() {
            cx.notify();
            return true;
        }
        if ssh.draft_probe.is_some() {
            self.cancel_ssh_draft_probe(cx);
            return true;
        }
        if ssh.confirm.take().is_some() {
            cx.notify();
            return true;
        }
        if ssh.add_tab().is_some() || ssh.server_draft.is_some() || ssh.cred_draft.is_some() {
            if !ssh.busy() {
                ssh.close_add();
                ssh.close_credential_form();
                cx.notify();
            }
            return true;
        }
        if ssh.select_mode || !ssh.selected_ids.is_empty() {
            ssh.select_mode = false;
            ssh.selected_ids.clear();
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn local_ssh_available(&self) -> bool {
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
        if let Some(tok) = self.send_service(
            "ssh",
            0,
            json!({ "action": action, "loginDetails": true }),
            cx,
        ) {
            self.live_ssh.loading = true;
            self.live_ssh.load_error = None;
            self.live_ssh.pending_token = Some((tok, PendingKind::Load));
        } else {
            self.live_ssh.load_error = Some("request_failed".into());
        }
        cx.notify();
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
        let request = json!({"action":"openConfig","serverId":id,"expectedRevision":revision});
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
        } else {
            self.live_ssh.notice = Some((false, "request_failed".into()));
        }
        cx.notify();
    }

    pub(crate) fn toggle_ssh_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        self.dispatch_ssh_mutation(
            json!({
                "action": "setEnabled",
                "enabled": enabled,
                "expectedRevision": rev,
            }),
            cx,
        );
        if !enabled {
            self.notice(
                self.theme.setting("sshServers.toast.disabledDisconnected"),
                cx,
            );
        }
    }

    pub(crate) fn bulk_update_ssh_servers(&mut self, patch: Value, cx: &mut Context<Self>) {
        if self.live_ssh.selected_ids.is_empty() {
            return;
        }
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        let ids: Vec<String> = self.live_ssh.selected_ids.iter().cloned().collect();
        self.dispatch_ssh_mutation(
            json!({
                "action": "bulkUpdateServers",
                "ids": ids,
                "patch": patch,
                "expectedRevision": rev,
            }),
            cx,
        );
    }

    pub(crate) fn confirm_delete_selected_ssh_servers(&mut self, cx: &mut Context<Self>) {
        if self.live_ssh.selected_ids.is_empty() {
            return;
        }
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        let ids: Vec<String> = self.live_ssh.selected_ids.iter().cloned().collect();
        self.dispatch_ssh_mutation(
            json!({
                "action": "deleteServers",
                "serverIds": ids,
                "expectedRevision": rev,
            }),
            cx,
        );
    }

    pub(crate) fn import_ssh_config(&mut self, cx: &mut Context<Self>) {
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
            "group": group,
            "tier": tier,
            "expectedRevision": batch.revision,
        });
        self.dispatch_ssh_mutation(payload, cx);
    }

    pub(crate) fn probe_ssh_servers(
        &mut self,
        server_ids: Vec<String>,
        sign_in: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.local_ssh_available() || server_ids.is_empty() {
            return;
        }
        let ids: Vec<String> = server_ids
            .into_iter()
            .filter(|id| !self.live_ssh.checking_ids.contains(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        for id in &ids {
            self.live_ssh.dismissed_keys.remove(id);
            self.live_ssh.checking_ids.insert(id.clone());
        }
        if let Some(tok) = self.send_service(
            "ssh",
            0,
            json!({
                "action": "probeServers",
                "loginDetails": true,
                "serverIds": ids,
                "signIn": sign_in,
            }),
            cx,
        ) {
            self.live_ssh.probe_tokens.insert(tok, ids);
        } else {
            for id in &ids {
                self.live_ssh.checking_ids.remove(id);
            }
        }
        cx.notify();
    }

    pub(crate) fn probe_all_ssh_servers(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = self.live_ssh.snapshot.as_ref() else {
            return;
        };
        let ids: Vec<String> = snap.servers.iter().map(|s| s.id.clone()).collect();
        // Batch probing never interrupts the user with interactive 2FA prompts.
        self.probe_ssh_servers(ids, false, cx);
    }

    pub(crate) fn probe_ssh_draft(
        &mut self,
        trusted_key: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if !self.local_ssh_available() || self.live_ssh.busy() {
            return;
        }
        let Some(draft) = self.live_ssh.server_draft.clone() else {
            return;
        };
        if draft.mode != ServerFormMode::Add || draft.sign_in != SshSignIn::Credential {
            return;
        }
        match self.live_ssh.draft_probe.as_ref().map(|p| &p.phase) {
            Some(DraftProbePhase::Connecting | DraftProbePhase::Mismatch { .. }) => return,
            Some(DraftProbePhase::HostKey {
                algorithm,
                fingerprint,
            }) => {
                if !trusted_key
                    .as_ref()
                    .is_some_and(|(a, fp)| a == algorithm && fp == fingerprint)
                {
                    return;
                }
            }
            _ if trusted_key.is_some() => return,
            _ => {}
        }
        let Some(login) = self.live_ssh.inline_login.as_ref() else {
            return;
        };
        if self.live_ssh.form_composing(cx) || !login.can_probe(&draft, cx) {
            return;
        }
        let target = match self.live_ssh.probe_target(cx) {
            Ok(target) => target,
            Err(code) => {
                self.live_ssh.form_error = Some(code.to_owned());
                cx.notify();
                return;
            }
        };
        if self
            .live_ssh
            .draft_probe
            .as_ref()
            .is_some_and(|p| p.target != target)
        {
            self.cancel_ssh_draft_probe(cx);
            return;
        }
        let probe_login = match login.build_probe_login(&draft, cx) {
            Ok(val) => val,
            Err(code) => {
                self.live_ssh.form_error = Some(code.to_owned());
                cx.notify();
                return;
            }
        };
        if !self.ssh_server_available(&draft, &target.host, target.port, &target.username, cx) {
            return;
        }
        if let Some((ref algo, ref fp)) = trusted_key {
            self.live_ssh.trusted_draft_key = Some((target.clone(), algo.clone(), fp.clone()));
        }
        let effective_trust = trusted_key.or_else(|| {
            self.live_ssh
                .trusted_draft_key
                .as_ref()
                .filter(|(t, _, _)| t == &target)
                .map(|(_, algo, fp)| (algo.clone(), fp.clone()))
        });
        self.live_ssh.draft_probe = None;
        self.live_ssh.draft_probe_seq = self.live_ssh.draft_probe_seq.wrapping_add(1);
        let request_id = format!("gpui-draft-{}", self.live_ssh.draft_probe_seq);
        let mut payload = json!({
            "action": "probeDraft",
            "requestId": request_id,
            "host": target.host,
            "port": target.port,
            "username": target.username,
            "login": probe_login,
            "signIn": true,
        });
        if let Some(jump) = draft.jump_server_id {
            payload["jumpServerId"] = json!(jump);
        }
        if let Some((ref algo, ref fp)) = effective_trust {
            payload["trustedKey"] = json!({ "algorithm": algo, "fingerprint": fp });
        }
        self.live_ssh.form_error = None;
        let token = self.send_service("ssh", 0, payload, cx);
        if token.is_some() {
            self.live_ssh.draft_probe = Some(DraftProbeState {
                request_id,
                token,
                target,
                phase: DraftProbePhase::Connecting,
                trusted_key: effective_trust,
            });
        } else {
            self.live_ssh.form_error = Some("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn cancel_ssh_draft_probe(&mut self, cx: &mut Context<Self>) {
        let Some(probe) = self.live_ssh.draft_probe.take() else {
            return;
        };
        if probe.phase == DraftProbePhase::Connecting {
            let _ = self.send_service(
                "ssh",
                0,
                json!({ "action": "cancelDraftProbe", "requestId": probe.request_id }),
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn revoke_ssh_lease(&mut self, lease_id: Option<&str>, cx: &mut Context<Self>) {
        let payload = match lease_id {
            Some(id) => json!({ "action": "revokeLease", "leaseId": id }),
            None => json!({ "action": "revokeLease", "all": true }),
        };
        self.dispatch_ssh_mutation(payload, cx);
    }

    pub(crate) fn stop_ssh_forward(&mut self, forward_id: Option<&str>, cx: &mut Context<Self>) {
        let payload = match forward_id {
            Some(id) => json!({ "action": "stopForward", "id": id }),
            None => json!({ "action": "stopForward", "all": true }),
        };
        self.dispatch_ssh_mutation(payload, cx);
    }

    pub(crate) fn list_ssh_key_files(&mut self, cx: &mut Context<Self>) {
        if !self.local_ssh_available() || self.live_ssh.key_files_loading {
            return;
        }
        if let Some(tok) = self.send_service("ssh", 0, json!({ "action": "listKeyFiles" }), cx) {
            self.live_ssh.key_files_loading = true;
            self.live_ssh.key_files_token = Some(tok);
            self.live_ssh.key_files_error = false;
        } else {
            self.live_ssh.key_files_error = true;
        }
        cx.notify();
    }

    pub(crate) fn list_ssh_agent_keys(
        &mut self,
        provider: SshAgentProvider,
        socket_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.local_ssh_available() {
            return;
        }
        let provider_str = match provider {
            SshAgentProvider::System => "system",
            SshAgentProvider::OnePassword => "1password",
            SshAgentProvider::Custom => "custom",
        };
        let socket =
            socket_path.filter(|s| provider != SshAgentProvider::System && !s.trim().is_empty());
        if provider == SshAgentProvider::Custom && socket.is_none() {
            self.live_ssh.agent_keys = None;
            self.live_ssh.agent_keys_token = None;
            cx.notify();
            return;
        }
        let mut payload = json!({
            "action": "listAgentKeys",
            "agentProvider": provider_str,
        });
        if let Some(path) = socket {
            payload["agentSocketPath"] = json!(path);
        }
        if let Some(tok) = self.send_service("ssh", 0, payload, cx) {
            self.live_ssh.agent_keys = Some(AgentKeysState::Loading);
            self.live_ssh.agent_keys_token = Some(tok);
        } else {
            self.live_ssh.agent_keys_token = None;
            self.live_ssh.agent_keys =
                Some(AgentKeysState::Unavailable("request_failed".to_owned()));
        }
        cx.notify();
    }

    pub(crate) fn confirm_delete_ssh_server(&mut self, server_id: &str, cx: &mut Context<Self>) {
        let Some(rev) = self.live_ssh.snapshot.as_ref().map(|s| s.revision) else {
            return;
        };
        self.dispatch_ssh_mutation(
            json!({
                "action": "deleteServer",
                "serverId": server_id,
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
        self.live_ssh.notice = None;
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
        self.live_ssh.draft_probe = None;
        self.live_ssh.split_note = None;
        self.live_ssh.trusted_draft_key = None;
        self.live_ssh.quick_password = None;
        self.live_ssh.close_add();
        self.settings.open_menu = None;
        self.live_ssh.more_open = jump_server_id.is_some()
            || editing.is_some_and(|s| {
                !s.groups.is_empty() || s.tier == Some(SshTier::Production) || !s.note.is_empty()
            });
        self.live_ssh.host_touched = editing.is_some();
        self.live_ssh.host_length = editing.map_or(0, |s| s.host.chars().count());
        self.init_ssh_inline_login(editing, window, cx);
        let (mode, name, alias, host, port, user, note, tier, sign_in, cred_id) = match editing {
            Some(s) => (
                ServerFormMode::Edit(s.id.clone()),
                s.name.clone().unwrap_or_default(),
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
                String::new(),
                "22".to_owned(),
                String::new(),
                String::new(),
                SshTier::Standard,
                SshSignIn::Credential,
                None,
            ),
        };
        if let Some(ent) = &self.live_ssh.name_input {
            ent.update(cx, |s, cx| s.set_value(name, window, cx));
        }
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
        });
        let initial = if editing.is_some() {
            &self.live_ssh.name_input
        } else {
            &self.live_ssh.host_input
        };
        if let Some(input) = initial {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn ssh_server_available(
        &mut self,
        draft: &ServerDraft,
        host: &str,
        port: u16,
        user: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(snap) = self.live_ssh.snapshot.as_ref() else {
            return false;
        };
        let name = self
            .live_ssh
            .name_input
            .as_ref()
            .map(|input| input.read(cx).value())
            .unwrap_or_default();
        if draft.duplicate(snap, host, port, user).is_some()
            || draft.name_conflict(snap, &name).is_some()
        {
            self.live_ssh.host_touched = true;
            cx.notify();
            return false;
        }
        if self
            .live_ssh
            .group_input
            .as_ref()
            .is_some_and(|field| !valid_group(field.read(cx).value().trim()))
        {
            self.live_ssh.form_error = Some("invalid_group".into());
            cx.notify();
            return false;
        }
        true
    }

    pub(crate) fn submit_ssh_server_form(&mut self, cx: &mut Context<Self>) {
        if self
            .live_ssh
            .server_draft
            .as_ref()
            .is_some_and(|s| s.mode == ServerFormMode::Add)
        {
            self.probe_ssh_draft(None, cx);
        } else {
            self.submit_ssh_server_form_with_trust(None, cx);
        }
    }

    pub(crate) fn submit_ssh_server_form_with_trust(
        &mut self,
        trust_key: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(snap) = self.live_ssh.snapshot.clone() else {
            return;
        };
        let rev = snap.revision;
        let Some(draft) = self.live_ssh.server_draft.clone() else {
            return;
        };
        if !self.local_ssh_available()
            || self.live_ssh.busy()
            || self.live_ssh.form_composing(cx)
            || self.live_ssh.draft_probe.as_ref().is_some_and(|probe| {
                self.live_ssh.probe_target(cx).as_ref().ok() != Some(&probe.target)
            })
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
            cx.notify();
            return;
        }
        let name = self
            .live_ssh
            .name_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().trim().to_owned());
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

        let alias_for_validation = if draft.mode == ServerFormMode::Add && alias.trim().is_empty() {
            "server"
        } else {
            &alias
        };
        let (validated_alias, host, port, username) =
            match validate_server_fields(alias_for_validation, &host, &port_raw, &user) {
                Ok(valid) => valid,
                Err(code) => {
                    self.live_ssh.form_error = Some(code.to_owned());
                    cx.notify();
                    return;
                }
            };

        if (draft.mode != ServerFormMode::Add && port_raw.trim().is_empty())
            || !self.ssh_server_available(&draft, &host, port, &username, cx)
        {
            return;
        }
        let existing_cred = match &draft.mode {
            ServerFormMode::Edit(id) => snap
                .servers
                .iter()
                .find(|s| s.id == *id)
                .and_then(|s| s.credential_id.as_deref())
                .and_then(|cid| snap.credentials.iter().find(|c| c.id == cid)),
            ServerFormMode::Add => None,
        };
        let display_name = if !name.is_empty() {
            name.as_str()
        } else if !alias.trim().is_empty() {
            alias.trim()
        } else {
            host.as_str()
        };
        let inline_login = if let Some(login) = &self.live_ssh.inline_login {
            match login.build_inline_login(
                display_name,
                existing_cred,
                existing_cred.is_none()
                    && draft.mode != ServerFormMode::Add
                    && !login.forking_shared,
                snap.encrypted_secrets,
                self.theme,
                cx,
            ) {
                Ok(val) => val,
                Err(code) => {
                    self.live_ssh.form_error = Some(code.to_owned());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };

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
            "name": if name.is_empty() { Value::Null } else { Value::String(name) },
            "host": host,
            "port": port,
            "username": username,
            "tier": tier,
            "note": note.trim(),
            "group": group,
            "jumpServerId": draft.jump_server_id,
            "signIn": sign_in,
            "credentialId": if draft.sign_in == SshSignIn::Credential { draft.credential_id } else { None },
            "expectedRevision": rev,
        });
        if !alias.trim().is_empty() || matches!(draft.mode, ServerFormMode::Edit(_)) {
            payload["alias"] = json!(validated_alias);
        }
        if let ServerFormMode::Edit(id) = draft.mode {
            payload["id"] = json!(id);
        }
        if let Some((algorithm, fingerprint)) = trust_key {
            payload["trustKey"] = json!({ "algorithm": algorithm, "fingerprint": fingerprint });
        }
        if let Some(login_val) = inline_login {
            payload["inlineLogin"] = login_val;
        }
        self.dispatch_ssh_mutation(payload, cx);
        if self.live_ssh.pending_token.is_some() {
            self.live_ssh.draft_probe = None;
            self.live_ssh.inline_login = None;
            self.live_ssh.split_note = None;
            self.live_ssh.trusted_draft_key = None;
            self.settings.open_menu = None;
        }
    }

    fn dispatch_ssh_mutation(&mut self, mut payload: Value, cx: &mut Context<Self>) {
        if self.live_ssh.busy() || !self.local_ssh_available() {
            return;
        }
        self.live_ssh.form_error = None;
        self.live_ssh.notice = None;
        payload["loginDetails"] = json!(true);
        if let Some(tok) = self.send_service("ssh", 0, payload, cx) {
            self.live_ssh.pending_token = Some((tok, PendingKind::Mutate));
        } else {
            self.live_ssh.notice = Some((false, "request_failed".to_owned()));
        }
        cx.notify();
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
                    this.cancel_ssh_draft_probe(cx);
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
        self.live_ssh.name_input = Some(make(t.setting("sshServers.addDialog.namePlaceholder")));
        self.live_ssh.alias_input = Some(make("prod-api"));
        self.live_ssh.user_input = Some(make("deploy"));
        self.live_ssh.port_input = Some(make("22"));
        self.live_ssh.note_input = Some(make(t.setting("sshServers.fields.notePlaceholder")));
        self.live_ssh.group_input = Some(make("production"));
        drop(make);

        let host_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.setting("sshServers.addDialog.addressPlaceholder"))
        });
        let host_sub = cx.subscribe_in(
            &host_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                let changed = matches!(event, InputEvent::Change);
                let enter = matches!(event, InputEvent::PressEnter { .. });
                if changed {
                    this.live_ssh.form_error = None;
                    this.cancel_ssh_draft_probe(cx);
                }
                if (!changed && !enter && !matches!(event, InputEvent::Blur))
                    || state.read(cx).is_composing()
                {
                    return;
                }
                let Some(draft) = this.live_ssh.server_draft.as_ref() else {
                    return;
                };
                let is_add = draft.mode == ServerFormMode::Add;
                let raw = state.read(cx).value().to_string();
                let length = raw.chars().count();
                let pasted = length > this.live_ssh.host_length + 1;
                this.live_ssh.host_length = length;
                this.live_ssh.host_touched |= !changed || pasted;
                if changed
                    && !this.live_ssh.split_note.as_deref().is_some_and(|src| {
                        address::split_address(src).is_some_and(|(_, host, _)| host == raw)
                    })
                {
                    this.live_ssh.split_note = None;
                }
                // Wait for blur on a typed address so a partial host or port is never split.
                if is_add
                    && (pasted || !changed)
                    && let Some((user, host, port)) = address::split_address(&raw)
                {
                    this.live_ssh.split_note =
                        (user.is_some() || port.is_some()).then(|| raw.trim().to_owned());
                    this.live_ssh.host_length = host.chars().count();
                    state.update(cx, |s, cx| s.set_value(host, window, cx));
                    if let Some(u) = user
                        && let Some(ent) = &this.live_ssh.user_input
                    {
                        ent.update(cx, |s, cx| s.set_value(u, window, cx));
                    }
                    if let Some(p) = port
                        && let Some(ent) = &this.live_ssh.port_input
                    {
                        ent.update(cx, |s, cx| s.set_value(p.to_string(), window, cx));
                    }
                    if enter && let Some(login) = &this.live_ssh.inline_login {
                        login.password.update(cx, |s, cx| s.focus(window, cx));
                    }
                } else if enter {
                    this.submit_ssh_server_form(cx);
                }
                cx.notify();
            },
        );
        self.live_ssh.subscriptions.push(host_sub);
        self.live_ssh.host_input = Some(host_input);
    }

    pub(crate) fn receive_ssh(
        &mut self,
        _id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0 {
            if let Ok(val) = result
                && let Some(kind) = val["event"].as_str()
            {
                if self.handle_ssh_sign_in_event(kind, &val, window, cx) {
                    return;
                }
                match kind {
                    "leases" => {
                        if let Ok(leases) =
                            serde_json::from_value::<Vec<SshLease>>(val["leases"].clone())
                            && let Some(snap) = self.live_ssh.snapshot.as_mut()
                        {
                            snap.active_leases = Some(leases.len());
                            snap.leases = leases;
                            cx.notify();
                        }
                    }
                    "forwards" => {
                        if let Ok(forwards) =
                            serde_json::from_value::<Vec<SshForward>>(val["forwards"].clone())
                            && let Some(snap) = self.live_ssh.snapshot.as_mut()
                        {
                            snap.active_forwards = Some(forwards.len());
                            snap.forwards = forwards;
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if self.receive_ssh_sign_in_answer(token, &result, window, cx) {
            cx.notify();
            return;
        }
        if let Some(ids) = self.live_ssh.probe_tokens.remove(&token) {
            for id in &ids {
                self.live_ssh.checking_ids.remove(id);
            }
            match result {
                Ok(val) => {
                    if let Ok(snap) = serde_json::from_value::<Snapshot>(val) {
                        self.live_ssh.apply_snapshot(snap);
                    }
                }
                Err(code) => {
                    if ids.len() == 1 {
                        self.live_ssh.notice = Some((false, code));
                    }
                }
            }
            cx.notify();
            return;
        }
        if self
            .live_ssh
            .draft_probe
            .as_ref()
            .is_some_and(|probe| probe.token == Some(token))
        {
            let Some(mut probe) = self.live_ssh.draft_probe.take() else {
                return;
            };
            if self.live_ssh.form_composing(cx)
                || self.live_ssh.probe_target(cx).as_ref().ok() != Some(&probe.target)
            {
                cx.notify();
                return;
            }
            probe.token = None;
            match result {
                Ok(val) => match serde_json::from_value::<DraftProbeResponse>(val) {
                    Ok(resp) => match resp.status.as_str() {
                        "verified" => {
                            let received = resp.algorithm.zip(resp.fingerprint);
                            if let (Some((_, expected)), Some((algorithm, fingerprint))) =
                                (&probe.trusted_key, &received)
                                && probe.trusted_key != received
                            {
                                probe.phase = DraftProbePhase::Mismatch {
                                    expected: Some(expected.clone()),
                                    received: Some(fingerprint.clone()),
                                    algorithm: Some(algorithm.clone()),
                                };
                                self.live_ssh.draft_probe = Some(probe);
                                self.live_ssh.trusted_draft_key = None;
                                cx.notify();
                                return;
                            }
                            self.submit_ssh_server_form_with_trust(
                                received.or(probe.trusted_key),
                                cx,
                            );
                            return;
                        }
                        "new_fingerprint" => {
                            if let (Some(algorithm), Some(fingerprint)) =
                                (resp.algorithm, resp.fingerprint)
                            {
                                probe.phase = DraftProbePhase::HostKey {
                                    algorithm,
                                    fingerprint,
                                };
                                probe.trusted_key = None;
                                self.live_ssh.trusted_draft_key = None;
                                self.live_ssh.draft_probe = Some(probe);
                            } else {
                                self.live_ssh.form_error = Some("request_failed".to_owned());
                            }
                        }
                        "mismatch" => {
                            probe.phase = DraftProbePhase::Mismatch {
                                expected: resp.expected_fingerprint,
                                received: resp.fingerprint,
                                algorithm: resp.algorithm,
                            };
                            probe.trusted_key = None;
                            self.live_ssh.trusted_draft_key = None;
                            self.live_ssh.draft_probe = Some(probe);
                        }
                        status => {
                            let auth_failed = status == "auth_failed";
                            let t = self.theme;
                            let unreachable = matches!(status, "unreachable" | "error");
                            let password =
                                self.live_ssh.inline_login.as_ref().is_some_and(|l| {
                                    l.mode == inline_login::InlineLoginMode::Password
                                });
                            let field = |input: &Option<Entity<InputState>>| {
                                input
                                    .as_ref()
                                    .map(|e| e.read(cx).value().trim().to_owned())
                                    .unwrap_or_default()
                            };
                            let message = if status == "git_only" {
                                t.setting("sshServers.addDialog.gitOnly").to_owned()
                            } else if auth_failed
                                && password
                                && matches!(
                                    resp.error_code.as_deref(),
                                    None | Some(
                                        "auth_failed" | "password_required" | "too_many_failures"
                                    )
                                )
                            {
                                t.setting("sshServers.addDialog.wrongPassword")
                                    .replace("{{user}}", &field(&self.live_ssh.user_input))
                            } else if unreachable {
                                let port = field(&self.live_ssh.port_input);
                                let title = t
                                    .setting("sshServers.addDialog.unreachableTitle")
                                    .replace("{{host}}", &field(&self.live_ssh.host_input))
                                    .replace(
                                        "{{port}}",
                                        if port.is_empty() { "22" } else { &port },
                                    );
                                match resp.error.filter(|s| !s.trim().is_empty()) {
                                    Some(detail) => format!("{title} · {detail}"),
                                    None => title,
                                }
                            } else {
                                resp.error
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or_else(|| {
                                        safe_error_text("request_failed", t).to_owned()
                                    })
                            };
                            probe.phase = DraftProbePhase::Problem {
                                unreachable,
                                auth_failed,
                                message,
                            };
                            self.live_ssh.draft_probe = Some(probe);
                        }
                    },
                    Err(_) => {
                        self.live_ssh.form_error = Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_ssh.form_error = Some(code);
                }
            }
            cx.notify();
            return;
        }
        if self.live_ssh.key_files_token == Some(token) {
            self.live_ssh.key_files_token = None;
            self.live_ssh.key_files_loading = false;
            self.live_ssh.key_files = result.ok().and_then(|val| {
                serde_json::from_value::<Vec<LocalKeyFile>>(val["files"].clone()).ok()
            });
            self.live_ssh.key_files_error = self.live_ssh.key_files.is_none();
            cx.notify();
            return;
        }
        if self.live_ssh.agent_keys_token == Some(token) {
            self.live_ssh.agent_keys_token = None;
            match result {
                Ok(val) if val["state"].as_str() == Some("ok") => {
                    self.live_ssh.agent_keys = Some(
                        match serde_json::from_value::<Vec<AgentKeyInfo>>(val["keys"].clone()) {
                            Ok(keys) => AgentKeysState::Ok(keys),
                            Err(_) => AgentKeysState::Unavailable("invalid_response".into()),
                        },
                    );
                }
                Ok(val) => {
                    let reason = val["reason"].as_str().unwrap_or("unavailable").to_owned();
                    self.live_ssh.agent_keys = Some(AgentKeysState::Unavailable(reason));
                }
                Err(code) => {
                    self.live_ssh.agent_keys = Some(AgentKeysState::Unavailable(code));
                }
            }
            cx.notify();
            return;
        }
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
            (PendingKind::Mutate, Ok(val)) => {
                let affected_ids: Vec<String> = val["affectedServerIds"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let single_saved_id = val["serverId"].as_str().map(str::to_owned);
                let imported_ids: Vec<String> = val["importedIds"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let reprobe = self.live_ssh.reprobe_after_mutate.take();
                match serde_json::from_value::<Snapshot>(val) {
                    Ok(snap) => {
                        self.live_ssh.apply_snapshot(snap);
                        self.live_ssh.confirm = None;
                        self.live_ssh.close_add();
                        self.live_ssh.inline_login = None;
                        self.live_ssh.quick_password = None;
                        self.live_ssh.split_note = None;
                        self.live_ssh.trusted_draft_key = None;
                        self.live_ssh.cred_draft = None;
                        self.live_ssh.form_error = None;
                        self.live_ssh.notice = Some((true, "saved".to_owned()));
                        if let Some(ids) = reprobe {
                            let sign_in = ids.len() == 1;
                            self.probe_ssh_servers(ids, sign_in, cx);
                        } else if !imported_ids.is_empty() {
                            self.probe_ssh_servers(imported_ids, false, cx);
                        } else if !affected_ids.is_empty() {
                            let sign_in = affected_ids.len() == 1;
                            self.probe_ssh_servers(affected_ids, sign_in, cx);
                        } else if let Some(id) = single_saved_id {
                            self.probe_ssh_servers(vec![id], true, cx);
                        }
                    }
                    Err(_) => {
                        self.live_ssh.notice = Some((false, "request_failed".to_owned()));
                    }
                }
            }
            (PendingKind::Mutate, Err(code)) => {
                self.live_ssh.reprobe_after_mutate = None;
                if let Some(draft) = self.live_ssh.server_draft.as_ref() {
                    let editing = self.live_ssh.snapshot.as_ref().and_then(|snap| snap.servers.iter()
                        .find(|s| Some(s.id.as_str()) == draft.editing_id())).cloned();
                    self.init_ssh_inline_login(editing.as_ref(), window, cx);
                    if let Some(draft) = &mut self.live_ssh.server_draft {
                        draft.credential_id = editing.as_ref().and_then(|s| s.credential_id.clone());
                        draft.sign_in = editing.as_ref().map_or(SshSignIn::Credential, |s| s.sign_in);
                    }
                }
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
            leases: vec![],
            forwards: vec![],
            active_leases: None,
            active_forwards: None,
        };
        st.apply_snapshot(base.clone());
        st.confirm = Some(DeleteTarget::Server("srv-1".to_owned()));
        let mut next = base;
        next.revision = 2;
        st.apply_snapshot(next);
        assert!(st.confirm.is_none());
    }
}
