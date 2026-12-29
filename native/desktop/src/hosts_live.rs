//! Live remote hosts management state and host service bridge for GPUI `--live` mode.
//! Drives the `hosts` service over the shared live pipe with strict known-ID checks,
//! pairing link secrecy (cleared immediately on submit, never echoed), explicit SSH
//! deployment confirmation, and snapshot-bound two-step host removal.
pub(crate) mod connect_all;
mod files;
pub(super) mod incoming;
pub(crate) mod index;
pub(crate) mod remote_devices;
pub(crate) mod remote_pair;
mod routes;
mod scope;
mod ssh;
pub(super) mod topology;
mod view;
pub(crate) mod workspaces;
pub(crate) mod wsl;

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, settings::SectionId, ui::Theme};

// Must stay aligned with `PAIRING_URL` and `HEADER_BYTES` (1 + 32 + 32 = 65 bytes -> 87 base64url chars)
// in `src/shared/remote/pairing.ts`.
const PAIRING_URL_PREFIX: &str = "https://kettu.sh/pair#";
const MIN_PAIRING_FRAGMENT_CHARS: usize = 87;
const MAX_LINK_CHARS: usize = 4096;
const MAX_SSH_TARGET_CHARS: usize = 255;
const MAX_IDENTITY_FILE_CHARS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HostConnState {
    Online,
    Connecting,
    Offline,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StopReason {
    Removed,
    UpdateClient,
    UpdateHost,
    OtherAccount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RelayProblem {
    HostOffline,
    Unreachable,
    WrongAccount,
    SignedOut,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostItem {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) system_name: Option<String>,
    pub(crate) platform: String,
    pub(crate) online: bool,
    #[serde(default)]
    pub(crate) standby: bool,
    pub(crate) state: HostConnState,
    #[serde(default)]
    pub(crate) disconnected: bool,
    #[serde(default)]
    pub(crate) stop_reason: Option<StopReason>,
    #[serde(default)]
    pub(crate) relay_problem: Option<RelayProblem>,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) via: Option<String>,
    #[serde(default)]
    pub(crate) link: Option<topology::WireHostLink>,
    #[serde(default)]
    pub(crate) fleet_status: Option<topology::WireFleetStatus>,
    #[serde(default)]
    pub(crate) is_ssh: bool,
    #[serde(default)]
    pub(crate) ssh_target: Option<String>,
    #[serde(default)]
    pub(crate) ssh_port: Option<u16>,
    #[serde(flatten)]
    ssh_status: ssh::HostFields,
    #[serde(default)]
    pub(crate) wsl: Option<wsl::WslRoute>,
    #[serde(default)]
    pub(crate) wsl_paused: Option<wsl::WslPauseReason>,
    #[serde(default)]
    pub(crate) direct_addresses: Vec<String>,
    #[serde(default)]
    routes: Option<routes::Routes>,
    #[serde(default)]
    pub(crate) device_name: Option<String>,
    #[serde(default)]
    pub(crate) generation: Option<u64>,
    #[serde(default)]
    pub(crate) added_at: Option<i64>,
    #[serde(default)]
    pub(crate) last_online_at: Option<i64>,
}

impl HostItem {
    pub(crate) fn is_removed(&self) -> bool {
        self.state == HostConnState::Stopped && self.stop_reason == Some(StopReason::Removed)
    }

    fn can_update_relay(&self) -> bool {
        !self.is_ssh
            && self.wsl.is_none()
            && !matches!(
                self.stop_reason,
                Some(StopReason::Removed | StopReason::OtherAccount)
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PairingMode {
    Link,
    Ssh,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PairingPhase {
    Connecting,
    Confirm,
    Ssh,
    Added,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SshStep {
    Connecting,
    Installing,
    Updating,
    Adding,
    Opening,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairingState {
    pub(crate) pair_id: u64,
    pub(crate) mode: PairingMode,
    pub(crate) phase: PairingPhase,
    #[serde(default)]
    pub(crate) confirm_code: Option<String>,
    #[serde(default)]
    pub(crate) matched: bool,
    #[serde(default)]
    pub(crate) ssh_step: Option<SshStep>,
    #[serde(default)]
    pub(crate) ssh_version: Option<String>,
    #[serde(default)]
    pub(crate) ssh_from_version: Option<String>,
    #[serde(default)]
    pub(crate) ssh_target: Option<String>,
    #[serde(default)]
    pub(crate) added_host_id: Option<String>,
    #[serde(default)]
    pub(crate) added_host_name: Option<String>,
    #[serde(default)]
    pub(crate) updated: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl PairingState {
    pub(crate) fn in_flight(&self) -> bool {
        matches!(
            self.phase,
            PairingPhase::Connecting | PairingPhase::Confirm | PairingPhase::Ssh
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IdentityStatus {
    #[serde(default)]
    pub(crate) plain_text_key: bool,
    #[serde(default)]
    pub(crate) key_failed: bool,
    #[serde(default)]
    pub(crate) degraded: bool,
}

impl IdentityStatus {
    pub(crate) fn is_degraded(self) -> bool {
        self.degraded || self.plain_text_key || self.key_failed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RelayState {
    Off,
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelayCandidate {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelayDiscovery {
    pub(crate) state: RelayState,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) candidates: Vec<RelayCandidate>,
}

impl RelayDiscovery {
    pub(crate) fn candidate(&self, id: &str) -> Option<&RelayCandidate> {
        self.candidates.iter().find(|c| c.id == id)
    }

    pub(crate) fn can_stop(&self) -> bool {
        self.enabled || self.state == RelayState::Loading
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub(crate) revision: u64,
    #[serde(default)]
    pub(crate) self_device_id: Option<String>,
    #[serde(default)]
    pub(crate) auto_update_ssh_daemons: Option<bool>,
    #[serde(default)]
    pub(crate) relay_nodes: Vec<routes::Node>,
    #[serde(default)]
    pub(crate) relay_preference_unavailable: bool,
    #[serde(default)]
    pub(crate) hosts: Vec<HostItem>,
    #[serde(default)]
    pub(crate) pairing: Option<PairingState>,
    #[serde(default)]
    pub(crate) identity: IdentityStatus,
    #[serde(default)]
    pub(crate) relay: Option<RelayDiscovery>,
    #[serde(default)]
    pub(crate) wsl_adds: Vec<wsl::WslAddEntry>,
    #[serde(default)]
    pub(crate) connect_all: Option<connect_all::ConnectAllBatch>,
}

impl Snapshot {
    pub(crate) fn host(&self, host_id: &str) -> Option<&HostItem> {
        self.hosts.iter().find(|h| h.id == host_id)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AddMode {
    #[default]
    Link,
    Ssh,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValidatedSsh {
    pub(crate) target: String,
    pub(crate) ssh_port: Option<u16>,
    pub(crate) identity_file: Option<String>,
}

impl ValidatedSsh {
    pub(crate) fn payload(&self) -> Value {
        let mut obj = self.address();
        obj.insert("action".to_owned(), json!("addSsh"));
        obj.insert("confirmedDeploy".to_owned(), json!(true));
        Value::Object(obj)
    }

    fn address(&self) -> serde_json::Map<String, Value> {
        let mut obj = serde_json::Map::new();
        obj.insert("target".to_owned(), json!(self.target));
        if let Some(port) = self.ssh_port {
            obj.insert("sshPort".to_owned(), json!(port));
        }
        if let Some(file) = &self.identity_file {
            obj.insert("identityFile".to_owned(), json!(file));
        }
        obj
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRemove {
    pub(crate) host_id: String,
    pub(crate) host_name: String,
    pub(crate) revision: u64,
}

impl PendingRemove {
    pub(crate) fn still_valid_for(&self, snapshot: &Snapshot) -> bool {
        snapshot.revision == self.revision && snapshot.host(&self.host_id).is_some()
    }

    pub(crate) fn payload(&self) -> Value {
        json!({
            "action": "remove",
            "hostId": self.host_id,
            "confirmed": true,
            "expectedRevision": self.revision,
        })
    }
}

pub(crate) fn relay_enable_payload(snapshot: &Snapshot) -> Option<Value> {
    if snapshot.identity.key_failed {
        return None;
    }
    let relay = snapshot.relay.as_ref()?;
    if relay.enabled
        || relay.state == RelayState::Loading
        || relay.reason.as_deref() == Some("unsupported")
    {
        return None;
    }
    Some(json!({
        "action": "enableRelay",
        "confirmed": true,
        "revision": snapshot.revision,
    }))
}

pub(crate) fn relay_pair_payload(snapshot: &Snapshot, candidate_id: &str) -> Option<Value> {
    if snapshot.identity.key_failed
        || snapshot
            .pairing
            .as_ref()
            .is_some_and(PairingState::in_flight)
    {
        return None;
    }
    let relay = snapshot.relay.as_ref()?;
    if !relay.enabled || relay.state != RelayState::Ready || relay.candidate(candidate_id).is_none()
    {
        return None;
    }
    Some(json!({
        "action": "pairRelay",
        "candidateId": candidate_id,
        "confirmed": true,
        "revision": snapshot.revision,
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionNotice {
    ReconnectRequested(String),
    HostDisconnected(String),
    HostRemoved(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormError {
    InvalidLink,
    MissingSshTarget,
    InvalidSshTarget,
    InvalidSshPort,
    InvalidKeyFile,
}

impl FormError {
    pub(crate) fn message(self, t: Theme) -> &'static str {
        match self {
            Self::InvalidLink => t.setting("hosts.add.invalid"),
            Self::MissingSshTarget => t.tr(
                "Enter an SSH address or config alias (for example, lin@dev-box).",
                "请输入 SSH 地址或配置别名（例如 lin@dev-box）。",
            ),
            Self::InvalidSshTarget => t.tr(
                "Enter a valid SSH host, config alias or ssh:// address without a password.",
                "请输入有效的 SSH 主机、配置别名或不含密码的 ssh:// 地址。",
            ),
            Self::InvalidSshPort => t.tr(
                "Port must be a whole number from 1 to 65535.",
                "端口必须是 1 到 65535 之间的整数。",
            ),
            Self::InvalidKeyFile => t.tr(
                "Key file must be an absolute path without control characters.",
                "密钥文件必须是不含控制字符的绝对路径。",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingKind {
    Load,
    Mutation(Option<ActionNotice>),
    Pairing { close_on_reply: bool },
}

struct Pending {
    id: usize,
    token: u32,
    kind: PendingKind,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) workspaces: workspaces::State,
    filter_save: Option<u32>,
    pub(crate) index: index::State,
    files: files::State,
    route_dialog: Option<routes::Dialog>,
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) last_notice: Option<ActionNotice>,
    pub(crate) add_open: bool,
    pub(crate) add_focus: Option<gpui::FocusHandle>,
    add_previous: Option<gpui::FocusHandle>,
    update_target: Option<String>,
    pub(crate) add_mode: AddMode,
    pub(crate) form_error: Option<FormError>,
    pub(crate) confirm_ssh: Option<ValidatedSsh>,
    pub(crate) confirm_remove: Option<PendingRemove>,
    edit_name: Option<view::detail::NameEditor>,
    pub(crate) link_input: Option<Entity<InputState>>,
    pub(crate) ssh_target_input: Option<Entity<InputState>>,
    pub(crate) ssh_port_input: Option<Entity<InputState>>,
    pub(crate) ssh_key_input: Option<Entity<InputState>>,
    inputs_locale_zh: Option<bool>,
    subscriptions: Vec<Subscription>,
    pub(crate) incoming: incoming::State,
    pub(crate) topology: topology::State,
    pub(crate) wsl: wsl::State,
    ssh: ssh::State,
    pub(crate) connect_all: connect_all::State,
    pub(crate) remote_pair: remote_pair::State,
    pub(crate) remote_devices: remote_devices::State,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some() || self.ssh.is_managing()
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.ssh.is_managing()
            || self
                .pending
                .as_ref()
                .is_some_and(|p| !matches!(p.kind, PendingKind::Load))
    }

    fn link_request(&self, link: String) -> Option<Value> {
        let Some(id) = self.update_target.as_ref() else {
            return Some(json!({"action":"pair","link":link}));
        };
        let snapshot = self.snapshot.as_ref()?;
        let host = snapshot.host(id).filter(|h| h.can_update_relay())?;
        Some(
            json!({"action":"updateRelay","link":link,"hostId":host.id,"expectedRevision":snapshot.revision}),
        )
    }

    fn update_name(&self) -> Option<&str> {
        let id = self.update_target.as_ref()?;
        Some(
            self.snapshot
                .as_ref()
                .and_then(|s| s.host(id))
                .map_or("", |host| host.name.as_str()),
        )
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    pub(crate) fn pairing_in_flight(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| {
            s.pairing.as_ref().is_some_and(PairingState::in_flight)
                || s.connect_all
                    .as_ref()
                    .is_some_and(connect_all::ConnectAllBatch::in_flight)
        })
    }

    pub(crate) fn receive(&mut self, id: usize, token: u32, result: Result<Value, String>) -> bool {
        let completed_notice = if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return false;
            }
            None
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return false;
            };
            match pending.kind {
                PendingKind::Load | PendingKind::Pairing { .. } => None,
                PendingKind::Mutation(notice) => notice,
            }
        };

        let snapshot = match result {
            Ok(data) => match serde_json::from_value::<Snapshot>(data) {
                Ok(snapshot) if snapshot.revision > 0 => snapshot,
                _ => {
                    self.record_error("request_failed".to_owned());
                    return true;
                }
            },
            Err(code) => {
                self.record_error(code);
                return true;
            }
        };

        if self
            .snapshot
            .as_ref()
            .is_some_and(|current| snapshot.revision <= current.revision)
        {
            return token != 0;
        }

        self.apply_snapshot(snapshot, completed_notice);
        true
    }

    fn record_error(&mut self, code: String) {
        if matches!(
            code.as_str(),
            "conflict" | "not_found" | "operation_restricted"
        ) {
            self.confirm_remove = None;
        }
        self.last_notice = None;
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, notice: Option<ActionNotice>) {
        if let Some(confirm) = &self.confirm_remove
            && !confirm.still_valid_for(&snapshot)
        {
            self.confirm_remove = None;
            self.ssh.reset_remove();
        }
        self.wsl.sync_snapshot(&snapshot);
        self.ssh.sync_snapshot(&snapshot);
        self.remote_devices.invalidate_offline(&snapshot.hosts);
        self.snapshot = Some(snapshot);
        self.failed = false;
        self.last_error = None;
        if notice.is_some() {
            self.last_notice = notice;
        }
    }

    fn online_host(&self, host_id: &str) -> Option<&HostItem> {
        self.snapshot
            .as_ref()?
            .host(host_id)
            .filter(|host| host.online)
    }
}

// Only outbound pairing accepts a short code. A QR invitation received from
// the hosting service must remain a complete Kettu URL.
fn pairing_input(raw: &str) -> Result<String, FormError> {
    if raw.len() > MAX_LINK_CHARS || raw.chars().any(char::is_control) {
        return Err(FormError::InvalidLink);
    }
    let trimmed = raw.trim();
    if trimmed.starts_with(PAIRING_URL_PREFIX) {
        return validate_pairing_link(trimmed);
    }
    let value: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{2010}'..='\u{2015}'))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if value.len() != 8
        || !value
            .chars()
            .all(|c| "23456789ABCDEFGHJKMNPQRSTUVWXYZ".contains(c))
    {
        return Err(FormError::InvalidLink);
    }
    Ok(format!("{}-{}", &value[..4], &value[4..]))
}

/// Validates a pairing link before submit without echoing or retaining its secret fragment.
pub(crate) fn validate_pairing_link(raw: &str) -> Result<String, FormError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LINK_CHARS || trimmed.chars().any(char::is_control)
    {
        return Err(FormError::InvalidLink);
    }
    let Some(fragment) = trimmed.strip_prefix(PAIRING_URL_PREFIX) else {
        return Err(FormError::InvalidLink);
    };
    if !valid_pairing_fragment(fragment) {
        return Err(FormError::InvalidLink);
    }
    Ok(trimmed.to_owned())
}

fn valid_pairing_fragment(value: &str) -> bool {
    value.len() >= MIN_PAIRING_FRAGMENT_CHARS
        && value.len() % 4 != 1
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_absolute_key_path(value: &str) -> bool {
    if value.starts_with('/') || value.starts_with("\\\\") {
        return true;
    }
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub(crate) fn validate_ssh_draft(
    raw_target: &str,
    raw_port: &str,
    raw_key: &str,
) -> Result<ValidatedSsh, FormError> {
    let (target, ssh_port) = ssh::address::normalize(raw_target, raw_port)?;
    let key_trimmed = raw_key.trim();
    let identity_file = if key_trimmed.is_empty() {
        None
    } else if key_trimmed.encode_utf16().count() > MAX_IDENTITY_FILE_CHARS
        || key_trimmed.chars().any(char::is_control)
        || !is_absolute_key_path(key_trimmed)
    {
        return Err(FormError::InvalidKeyFile);
    } else {
        Some(key_trimmed.to_owned())
    };

    Ok(ValidatedSsh {
        target,
        ssh_port,
        identity_file,
    })
}

pub(crate) fn relay_reason_message(t: Theme, code: &str) -> &'static str {
    match code {
        "signed_out" => t.tr(
            "Sign in to your Kettu account to find computers on this account.",
            "请先登录 Kettu 账号，再查找同账号下的电脑。",
        ),
        "cloud_disabled" => t.tr(
            "Cloud services are off. Enable cloud services in Settings to search account computers.",
            "云服务已关闭，请先在设置中开启云服务后再查找同账号电脑。",
        ),
        "unavailable" => t.tr(
            "Kettu relay is currently unreachable. Check your connection and try again.",
            "当前无法连接 Kettu 官方中继，请检查网络后重试。",
        ),
        "expired" => t.tr(
            "The short-lived relay token expired. Refresh or search again to continue.",
            "本次短期中继凭据已过期，请刷新或重新开启查找。",
        ),
        "unauthorized" => t.tr(
            "Account relay authorization was rejected. Check your sign-in and try again.",
            "账号中继授权未通过，请检查登录状态后重试。",
        ),
        "unsupported" => t.tr(
            "Account relay discovery is not supported on this build.",
            "当前版本暂不支持同账号中继发现。",
        ),
        _ => t.tr(
            "Could not search computers on your account.",
            "无法查找同账号下的电脑。",
        ),
    }
}

pub(crate) fn safe_error_message(t: Theme, code: &str) -> &'static str {
    match code {
        "signed_out" | "cloud_disabled" | "unavailable" | "expired" | "unauthorized"
        | "unsupported" => relay_reason_message(t, code),
        "host_start_failed" => t.tr(
            "Could not decrypt or initialize this computer’s remote identity key. No remote computers can be connected until your system keychain is unlocked. Check your keychain and retry.",
            "无法解开或初始化本机远程身份密钥，当前无法连接任何远程电脑。请检查系统钥匙串状态后重试。",
        ),
        "conflict" => t.tr(
            "The remote computer list changed before your action completed. Refresh and try again.",
            "操作完成前远程电脑列表已发生变化，请刷新核对后再试。",
        ),
        "not_found" => t.tr(
            "That remote computer or pairing request is no longer active. Refresh to update.",
            "该远程电脑或配对任务已不存在，请刷新查看最新状态。",
        ),
        "session_busy" => t.tr(
            "Another pairing or host action is already running. Finish or cancel it first.",
            "另一项配对或主机操作正在进行中，请先等待完成或取消。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "The host request could not be validated. Check the inputs and try again.",
            "主机请求校验未通过，请检查输入内容后重试。",
        ),
        "operation_restricted" => t.tr(
            "This action is not allowed for the selected computer right now.",
            "当前状态不允许对该电脑执行此操作。",
        ),
        "agent_unavailable" | "unsupported_op" => t.tr(
            "Remote host management is currently unavailable.",
            "当前暂不可用远程主机管理功能。",
        ),
        _ => t.tr(
            "Could not complete the remote host request.",
            "无法完成该远程主机请求。",
        ),
    }
}

pub(crate) fn pairing_failure_message(t: Theme, reason: &str) -> &'static str {
    match reason {
        "code_not_found" => t.setting("hosts.add.code_not_found"),
        "code_rate_limited" => t.setting("hosts.add.code_rate_limited"),
        "code_unavailable" => t.tr("Could not retrieve the pairing link. Check your connection.", "未能获取配对链接，请检查网络连接。"),
        "cloud_disabled" => t.tr("Use a full pairing link while Kettu cloud is off.", "关闭 Kettu 云服务时，请使用完整的配对链接。"),
        "void" => t.tr(
            "This pairing link expired, was already used, or was replaced. Create a new link on that computer.",
            "此配对链接已失效、已使用或已被替换，请在对方电脑重新生成链接。",
        ),
        "rejected" => t.tr(
            "The remote computer did not approve this connection.",
            "对方电脑拒绝了本次配对连接。",
        ),
        "unreachable" => t.tr(
            "Could not reach the remote computer within 15 seconds. Check network, VPN, or remote access settings.",
            "15 秒内未能连上对方电脑，请检查网络、VPN 以及对方远程访问状态。",
        ),
        "wrong_account" => t.tr(
            "Relay pairing requires signing in with the same Kettu account as the remote computer.",
            "经中继配对需要登录与对方电脑相同的 Kettu 账号。",
        ),
        "other_account" => t.tr(
            "This computer belongs to another Kettu account. Sign in with that account to use it.",
            "这台电脑属于另一个 Kettu 账号，请使用该账号登录后再试。",
        ),
        "signed_out" => t.tr(
            "This pairing link uses the Kettu relay, which requires signing in first.",
            "该配对链接需要经 Kettu 中继连接，请先登录 Kettu 账号后再试。",
        ),
        "update_client" => t.tr(
            "Kettu on this computer is too old for that remote computer. Update here and try again.",
            "本机 Kettu 版本过旧，请更新后再试。",
        ),
        "update_host" => t.tr(
            "Kettu on the remote computer is too old. Update it there and try again.",
            "对方电脑上的 Kettu 版本过旧，请先更新对方后再试。",
        ),
        "busy" => t.tr(
            "That computer is currently approving another device. Try again shortly.",
            "对方电脑正在确认另一台设备，请稍后再试。",
        ),
        "cooling_down" => t.tr(
            "That computer paused new pairing requests after several rejections. Try again later.",
            "对方电脑在连续拒绝后暂时停止接收配对请求，请稍后再试。",
        ),
        "host_offline" => t.tr(
            "That computer is offline on the relay.",
            "对方电脑当前未在线。",
        ),
        "other_host" => t.tr(
            "This pairing link belongs to a different computer.",
            "该配对链接属于另一台电脑。",
        ),
        "device_limit" => t.tr(
            "Your account has reached its device limit. Sign out an unused device or upgrade your plan.",
            "当前账号的设备数量已达上限，请先登出闲置设备或升级套餐。",
        ),
        "ssh_missing" => t.tr(
            "No ssh client was found on this computer. Install OpenSSH and try again.",
            "本机未找到 ssh 程序，请安装 OpenSSH 客户端后重试。",
        ),
        "ssh_unreachable" => t.tr(
            "Could not reach the SSH host. Verify the address and network/VPN reachability.",
            "无法连接到该 SSH 主机，请检查地址及网络或 VPN 连通性。",
        ),
        "ssh_auth" => t.tr(
            "SSH login was rejected. Make sure your ssh-agent or selected key can log in without a password prompt.",
            "SSH 登录被拒绝。请确认 ssh-agent 或所选密钥文件可免密登录。",
        ),
        "ssh_host_unknown" => t.tr(
            "This computer does not trust the SSH host key yet. Connect once in a terminal to verify its fingerprint.",
            "本机尚未信任该主机的 SSH 指纹，请先在终端连接一次并确认指纹。",
        ),
        "ssh_host_changed" => t.tr(
            "The SSH host key changed from your known_hosts record. Verify the server before retrying.",
            "该主机的 SSH 密钥与 known_hosts 记录不符，请先核实安全性并更新 known_hosts。",
        ),
        "ssh_forwarding" => t.tr(
            "The remote SSH server disables TCP forwarding. Enable AllowTcpForwarding and try again.",
            "远端 SSH 服务器禁用了端口转发，请开启 AllowTcpForwarding 后重试。",
        ),
        "ssh_unsupported" => t.tr(
            "That system or CPU architecture has no supported Kettu daemon package.",
            "目标机器的系统或架构暂不支持安装 Kettu 守护进程。",
        ),
        "ssh_install" => t.tr(
            "Installing or updating Kettu on the remote machine failed.",
            "在远端机器上安装或更新 Kettu 失败。",
        ),
        "ssh_not_running" => t.tr(
            "Kettu is installed there, but its daemon is not running. Start the daemon and try again.",
            "远端已安装 Kettu 但守护进程未运行，请先启动守护进程后重试。",
        ),
        "wsl_missing" => t.setting("hosts.add.wsl.errors.missing"),
        "wsl_uninitialized" => t.tr(
            "This WSL distribution has not finished first-time Linux user setup.",
            "该 WSL 发行版尚未完成首次 Linux 用户初始化。",
        ),
        "wsl_unsupported" => t.tr(
            "This WSL distribution is not supported by the Kettu daemon.",
            "该 WSL 发行版暂不支持运行 Kettu 守护进程。",
        ),
        "wsl_install" => t.tr(
            "Installing Kettu inside WSL failed.",
            "在 WSL 中安装 Kettu 失败。",
        ),
        "wsl_not_running" => t.tr(
            "Kettu is installed in WSL, but its daemon did not start.",
            "WSL 中已安装 Kettu 但守护进程未能启动。",
        ),
        _ => t.tr(
            "Could not add the remote computer.",
            "未能添加该远程电脑。",
        ),
    }
}

pub(crate) fn platform_label(platform: &str) -> &str {
    match platform {
        "darwin" => "macOS",
        "win32" => "Windows",
        "linux" => "Linux",
        other if !other.is_empty() && other != "unknown" => other,
        _ => "Unknown",
    }
}

pub(crate) fn platform_icon(platform: &str) -> &'static str {
    match platform {
        "darwin" => "AppleMark",
        "win32" => "WindowsMark",
        "linux" => "LinuxMark",
        _ => "ServerStack02Icon",
    }
}

pub(crate) fn via_label(t: Theme, via: &str) -> String {
    match via {
        "ssh" => "SSH".to_owned(),
        "wsl" => "WSL".to_owned(),
        "lan" => t.tr("Local network", "局域网").to_owned(),
        "direct" => t.tr("Direct", "直连").to_owned(),
        "p2p" => t.tr("P2P direct", "P2P 直连").to_owned(),
        "relay" => t.tr("Kettu relay", "Kettu 中继").to_owned(),
        "own_relay" | "own-relay" => t.tr("Own relay", "自建中继").to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn format_confirm_code(code: &str) -> String {
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

impl Workbench {
    pub(crate) fn open_remote_access_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_settings_host(window, cx);
        self.settings.open_section(SectionId::Remote);
        self.navigate(crate::Page::Settings, window, cx);
    }

    /// Opens the Computers page independently of the selected settings host.
    pub(crate) fn open_host_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_settings_host(window, cx);
        self.settings.open_section(SectionId::Hosts);
        self.navigate(crate::Page::Settings, window, cx);
    }

    pub(crate) fn load_live_hosts(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.needs_load() && self.services_ready() {
            self.request_hosts(json!({ "action": "list" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_live_hosts(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        self.live_hosts.confirm_remove = None;
        self.live_hosts.last_notice = None;
        self.request_hosts(json!({ "action": "refresh" }), PendingKind::Load, cx);
    }

    pub(crate) fn ensure_live_hosts_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let locale_changed = self.live_hosts.inputs_locale_zh != Some(t.zh);
        if locale_changed {
            self.live_hosts.inputs_locale_zh = Some(t.zh);
            let link_ph = t.setting("hosts.add.placeholder");
            let target_ph = t.tr("lin@dev-box or SSH alias", "lin@dev-box 或 SSH 别名");
            let port_ph = t.tr("Optional (22)", "选填（默认 22）");
            let key_ph = t.tr(
                "Optional absolute key path (/path/to/id_ed25519)",
                "选填密钥绝对路径（如 /path/to/id_ed25519）",
            );
            if let Some(ent) = &self.live_hosts.link_input {
                ent.update(cx, |s, cx| s.set_placeholder(link_ph, window, cx));
            }
            if let Some(ent) = &self.live_hosts.ssh_target_input {
                ent.update(cx, |s, cx| s.set_placeholder(target_ph, window, cx));
            }
            if let Some(ent) = &self.live_hosts.ssh_port_input {
                ent.update(cx, |s, cx| s.set_placeholder(port_ph, window, cx));
            }
            if let Some(ent) = &self.live_hosts.ssh_key_input {
                ent.update(cx, |s, cx| s.set_placeholder(key_ph, window, cx));
            }
        }

        if self.live_hosts.link_input.is_none() {
            let ph = t.setting("hosts.add.placeholder");
            let ent = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        if this.live_hosts.form_error == Some(FormError::InvalidLink) {
                            this.live_hosts.form_error = None;
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_host_pairing_link(window, cx);
                    }
                    _ => {}
                },
            );
            self.live_hosts.subscriptions.push(sub);
            self.live_hosts.link_input = Some(ent);
        }

        if self.live_hosts.ssh_target_input.is_none() {
            let ph = t.tr("lin@dev-box or SSH alias", "lin@dev-box 或 SSH 别名");
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.live_hosts.form_error = None;
                        this.live_hosts.confirm_ssh = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.stage_ssh_host_add(window, cx);
                    }
                    _ => {}
                },
            );
            self.live_hosts.subscriptions.push(sub);
            self.live_hosts.ssh_target_input = Some(ent);
        }

        if self.live_hosts.ssh_port_input.is_none() {
            let ph = t.tr("Optional (22)", "选填（默认 22）");
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.live_hosts.form_error = None;
                        this.live_hosts.confirm_ssh = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.stage_ssh_host_add(window, cx);
                    }
                    _ => {}
                },
            );
            self.live_hosts.subscriptions.push(sub);
            self.live_hosts.ssh_port_input = Some(ent);
        }

        if self.live_hosts.ssh_key_input.is_none() {
            let ph = t.tr(
                "Optional absolute key path (/path/to/id_ed25519)",
                "选填密钥绝对路径（如 /path/to/id_ed25519）",
            );
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &ent,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.live_hosts.form_error = None;
                        this.live_hosts.confirm_ssh = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.stage_ssh_host_add(window, cx);
                    }
                    _ => {}
                },
            );
            self.live_hosts.subscriptions.push(sub);
            self.live_hosts.ssh_key_input = Some(ent);
        }
    }

    fn clear_link_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ent) = self.live_hosts.link_input.clone() {
            ent.update(cx, |s, cx| s.clean(window, cx));
        }
    }

    pub(crate) fn toggle_live_hosts_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.add_open {
            self.live_hosts.update_target = None;
            self.live_hosts.wsl.clear_for_dialog_close();
            self.close_host_ssh_form(window, cx);
            self.close_dialog_pairing(cx);
            self.clear_link_input(window, cx);
            if let Some(previous) = self.live_hosts.add_previous.take() {
                previous.focus(window, cx);
            }
            self.live_hosts.add_focus = None;
        } else {
            self.live_hosts.add_previous = window.focused(cx);
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            self.live_hosts.add_focus = Some(focus);
        }
        self.live_hosts.add_open = !self.live_hosts.add_open;
        self.live_hosts.form_error = None;
        self.live_hosts.confirm_ssh = None;
        cx.notify();
    }

    pub(crate) fn open_add_computer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.add_open
            || self.is_remote_workspace()
            || self
                .live_hosts
                .snapshot
                .as_ref()
                .is_some_and(|s| s.identity.key_failed)
        {
            return;
        }
        if self.live.is_some() {
            self.load_live_hosts(cx);
        }
        self.ensure_live_hosts_inputs(window, cx);
        self.toggle_live_hosts_add(window, cx);
        self.dismiss_host_pairing(cx);
        if self.live_hosts.add_mode == AddMode::Ssh && !self.live_hosts.wsl.tab_active {
            self.read_host_ssh_config(window, cx);
        }
        if self.live_hosts.add_mode == AddMode::Link
            && let Some(input) = &self.live_hosts.link_input
        {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    fn open_host_relay_update(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.add_open
            || self.live_hosts.is_busy()
            || self.live_hosts.pairing_in_flight()
            || !self
                .live_hosts
                .snapshot
                .as_ref()
                .and_then(|s| s.host(id))
                .is_some_and(HostItem::can_update_relay)
        {
            return;
        }
        self.live_hosts.add_mode = AddMode::Link;
        self.open_add_computer(window, cx);
        if self.live_hosts.add_open {
            self.live_hosts.update_target = Some(id.to_owned());
        }
    }

    // A close can arrive before the host has assigned a pair ID. Cancel as soon
    // as we know it, then dismiss the terminal state for this dialog only.
    fn close_dialog_pairing(&mut self, cx: &mut Context<Self>) {
        if let Some(Pending {
            kind: PendingKind::Pairing { close_on_reply },
            ..
        }) = &mut self.live_hosts.pending
        {
            *close_on_reply = true;
        } else if self.live_hosts.pairing_in_flight() {
            self.cancel_host_pairing(cx);
            if let Some(Pending {
                kind: PendingKind::Pairing { close_on_reply },
                ..
            }) = &mut self.live_hosts.pending
            {
                *close_on_reply = true;
            }
        } else {
            self.dismiss_host_pairing(cx);
        }
    }

    pub(crate) fn close_add_computer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.live_hosts.add_open {
            return false;
        }
        if [
            &self.live_hosts.link_input,
            &self.live_hosts.ssh_target_input,
            &self.live_hosts.ssh_key_input,
            &self.live_hosts.ssh_port_input,
        ]
        .into_iter()
        .flatten()
        .any(|input| input.read(cx).is_composing())
        {
            return true;
        }
        if self.live_hosts.ssh.filter_composing(cx) || self.live_hosts.ssh.saving_address() {
            return true;
        }
        if self.live_hosts.confirm_ssh.is_some() {
            self.cancel_ssh_host_confirm(cx);
        } else {
            self.toggle_live_hosts_add(window, cx);
        }
        true
    }

    pub(crate) fn set_live_hosts_add_mode(
        &mut self,
        mode: AddMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.update_target.is_none()
            && (self.live_hosts.add_mode != mode || self.live_hosts.wsl.tab_active)
        {
            if self.live_hosts.add_mode == AddMode::Link && !self.live_hosts.wsl.tab_active {
                self.clear_link_input(window, cx);
            }
            self.live_hosts.wsl.tab_active = false;
            self.live_hosts.add_mode = mode;
            if mode == AddMode::Ssh && !self.live_hosts.ssh.config_loaded() {
                self.read_host_ssh_config(window, cx);
            }
            self.live_hosts.form_error = None;
            self.live_hosts.confirm_ssh = None;
            cx.notify();
        }
    }

    pub(crate) fn submit_host_pairing_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() || self.live_hosts.pairing_in_flight() {
            return;
        }
        let Some(input) = self.live_hosts.link_input.clone() else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let raw = input.read(cx).value().to_string();
        // Always clear the pairing link input on submit so secrets never linger on screen.
        input.update(cx, |s, cx| s.clean(window, cx));
        match pairing_input(&raw) {
            Ok(link) => {
                self.live_hosts.form_error = None;
                self.live_hosts.last_notice = None;
                let Some(request) = self.live_hosts.link_request(link) else {
                    self.live_hosts.record_error("conflict".to_owned());
                    cx.notify();
                    return;
                };
                self.request_hosts(
                    request,
                    PendingKind::Pairing {
                        close_on_reply: false,
                    },
                    cx,
                );
            }
            Err(err) => {
                self.live_hosts.form_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn stage_ssh_host_add(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() || self.live_hosts.pairing_in_flight() {
            return;
        }
        let composing = [
            &self.live_hosts.ssh_target_input,
            &self.live_hosts.ssh_port_input,
            &self.live_hosts.ssh_key_input,
        ]
        .into_iter()
        .flatten()
        .any(|input| input.read(cx).is_composing());
        if composing {
            return;
        }
        let target = self
            .live_hosts
            .ssh_target_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        let port = self
            .live_hosts
            .ssh_port_input
            .as_ref()
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        let key = self
            .live_hosts
            .ssh_key_input
            .as_ref()
            .filter(|_| self.live_hosts.ssh.key_file)
            .map_or_else(String::new, |e| e.read(cx).value().to_string());
        if self.live_hosts.ssh.key_file && key.trim().is_empty() {
            self.live_hosts.form_error = Some(FormError::InvalidKeyFile);
            cx.notify();
            return;
        }
        match validate_ssh_draft(&target, &port, &key) {
            Ok(validated) => {
                self.live_hosts.form_error = None;
                if self.live_hosts.ssh.editing.is_some() {
                    self.change_host_ssh_address(validated, cx);
                    return;
                }
                self.live_hosts.ssh.clear_batch();
                self.live_hosts.confirm_ssh = Some(validated);
                self.live_hosts.confirm_remove = None;
                self.live_hosts.last_error = None;
                cx.notify();
            }
            Err(err) => {
                self.live_hosts.confirm_ssh = None;
                self.live_hosts.form_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn cancel_ssh_host_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.confirm_ssh.take().is_some() {
            self.live_hosts.ssh.clear_batch();
            cx.notify();
        }
    }

    pub(crate) fn confirm_ssh_host_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() || self.live_hosts.pairing_in_flight() {
            return;
        }
        let Some(validated) = self.live_hosts.confirm_ssh.take() else {
            return;
        };
        if let Some(ent) = self.live_hosts.ssh_target_input.clone() {
            ent.update(cx, |s, cx| s.clean(window, cx));
        }
        if let Some(ent) = self.live_hosts.ssh_port_input.clone() {
            ent.update(cx, |s, cx| s.clean(window, cx));
        }
        if let Some(ent) = self.live_hosts.ssh_key_input.clone() {
            ent.update(cx, |s, cx| s.clean(window, cx));
        }
        self.live_hosts.form_error = None;
        self.live_hosts.last_notice = None;
        self.live_hosts.ssh.begin_batch(&validated.target);
        self.request_hosts(
            validated.payload(),
            PendingKind::Pairing {
                close_on_reply: false,
            },
            cx,
        );
    }

    pub(crate) fn cancel_host_pairing(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let Some(pair_id) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .filter(|p| p.in_flight())
            .map(|p| p.pair_id)
        else {
            return;
        };
        self.request_hosts(
            json!({ "action": "cancelPairing", "pairId": pair_id }),
            PendingKind::Pairing {
                close_on_reply: false,
            },
            cx,
        );
    }

    pub(crate) fn dismiss_host_pairing(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() || self.live_hosts.pairing_in_flight() {
            return;
        }
        if self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .is_none()
        {
            return;
        }
        self.request_hosts(
            json!({ "action": "dismissPairing" }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn reconnect_live_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let Some(host_name) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.host(&host_id))
            .filter(|h| !h.is_removed())
            .map(|h| h.name.clone())
        else {
            return;
        };
        self.live_hosts.confirm_remove = None;
        self.request_hosts(
            json!({ "action": "reconnect", "hostId": host_id }),
            PendingKind::Mutation(Some(ActionNotice::ReconnectRequested(host_name))),
            cx,
        );
    }

    pub(crate) fn stage_remove_live_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_hosts.snapshot.as_ref() else {
            return;
        };
        let Some(host) = snapshot.host(&host_id) else {
            return;
        };
        self.live_hosts.ssh.reset_remove();
        self.live_hosts.confirm_remove = Some(PendingRemove {
            host_id: host.id.clone(),
            host_name: host.name.clone(),
            revision: snapshot.revision,
        });
        self.live_hosts.confirm_ssh = None;
        self.live_hosts.last_error = None;
        self.live_hosts.last_notice = None;
        cx.notify();
    }

    pub(crate) fn cancel_remove_live_host(&mut self, cx: &mut Context<Self>) {
        self.live_hosts.ssh.reset_remove();
        if self.live_hosts.confirm_remove.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn confirm_remove_live_host(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() || self.live_hosts.ssh.checking_work() {
            return;
        }
        let Some(confirm) = self.live_hosts.confirm_remove.take() else {
            return;
        };
        let Some(snapshot) = self.live_hosts.snapshot.as_ref() else {
            self.live_hosts.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        };
        if !confirm.still_valid_for(snapshot) {
            self.live_hosts.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        if self.live_hosts.ssh.uninstall {
            self.uninstall_ssh_host(confirm, cx);
            return;
        }
        let notice = ActionNotice::HostRemoved(confirm.host_name.clone());
        self.request_hosts(confirm.payload(), PendingKind::Mutation(Some(notice)), cx);
    }

    pub(crate) fn enable_relay_discovery(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let Some(payload) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(relay_enable_payload)
        else {
            return;
        };
        self.live_hosts.confirm_ssh = None;
        self.live_hosts.confirm_remove = None;
        self.live_hosts.last_error = None;
        self.request_hosts(payload, PendingKind::Mutation(None), cx);
    }

    pub(crate) fn pair_relay_candidate(&mut self, candidate_id: String, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() || self.live_hosts.pairing_in_flight() {
            return;
        }
        let Some(payload) = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|snapshot| relay_pair_payload(snapshot, &candidate_id))
        else {
            return;
        };
        self.live_hosts.confirm_ssh = None;
        self.live_hosts.confirm_remove = None;
        self.live_hosts.last_error = None;
        self.request_hosts(payload, PendingKind::Mutation(None), cx);
    }

    /// Direct alias kept for topology inspector clicks until migrated to `pair_relay_candidate`.
    pub(crate) fn stage_pair_relay_candidate(
        &mut self,
        candidate_id: String,
        cx: &mut Context<Self>,
    ) {
        self.pair_relay_candidate(candidate_id, cx);
    }

    pub(crate) fn refresh_relay_discovery(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let enabled = self
            .live_hosts
            .snapshot
            .as_ref()
            .and_then(|s| s.relay.as_ref())
            .is_some_and(|r| r.enabled);
        if !enabled {
            return;
        }
        self.request_hosts(
            json!({ "action": "refreshRelay" }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    /// Immediately stops account relay discovery without confirmation, preempting in-flight loads.
    pub(crate) fn disable_relay_discovery(&mut self, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("hosts", 0, json!({ "action": "disableRelay" }), cx)
        {
            self.live_hosts.pending = Some(Pending {
                id: 0,
                token,
                kind: PendingKind::Mutation(None),
            });
            self.live_hosts.failed = false;
            self.live_hosts.last_error = None;
        } else {
            self.live_hosts.record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn open_live_host_sessions(
        &mut self,
        host_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.live_hosts.online_host(&host_id).cloned() else {
            return;
        };
        self.close_settings(window, cx);
        self.open_remote_workspace(host.id, host.name, window, cx);
    }

    pub(crate) fn open_live_host_remote_desktop(
        &mut self,
        host_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_id) = self
            .live_hosts
            .online_host(&host_id)
            .map(|host| host.id.clone())
        else {
            return;
        };
        self.close_settings(window, cx);
        self.navigate(crate::Page::RemoteDesktop, window, cx);
        self.select_rd_host(host_id, cx);
    }

    pub(crate) fn dismiss_hosts_error(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn dismiss_hosts_notice(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.last_notice.take().is_some() {
            cx.notify();
        }
    }

    fn request_hosts(&mut self, data: Value, kind: PendingKind, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        // Hosts service is profile-scoped and always uses id = 0.
        if let Some(token) = self.send_service("hosts", 0, data, cx) {
            self.live_hosts.pending = Some(Pending { id: 0, token, kind });
            self.live_hosts.failed = false;
            self.live_hosts.last_error = None;
        } else {
            self.live_hosts.record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_hosts(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.receive_workspace_index(token, &result, cx) {
            return;
        }
        if id == 0 && self.receive_host_files(token, &result, window, cx) {
            return;
        }
        if id == 0 && self.receive_fleet_update(token, &result, cx) {
            return;
        }
        if id == 0 && self.receive_fleet_topology(token) {
            return;
        }
        if id == 0 && self.receive_host_ssh(token, &result, window, cx) {
            return;
        }
        if id == 0 && self.receive_wsl(token, &result, cx) {
            return;
        }
        if id == 0 && self.receive_remote_pair(token, &result, window, cx) {
            return;
        }
        if id == 0 && self.receive_remote_devices(token, &result, cx) {
            return;
        }
        if id == 0
            && let Some(scope) = self.settings.host_scope.as_mut()
            && scope.pending(token)
        {
            scope.receive(result);
            self.confirm_remote_agent_disable(window, cx);
            cx.notify();
            return;
        }
        let close_on_reply = self.live_hosts.pending.as_ref().is_some_and(|p| {
            p.id == id
                && p.token == token
                && matches!(
                    p.kind,
                    PendingKind::Pairing {
                        close_on_reply: true
                    }
                )
        });
        if self.live_hosts.receive(id, token, result) {
            if close_on_reply && self.live_hosts.last_error.is_none() {
                self.close_dialog_pairing(cx);
            }
            self.advance_host_ssh_batch(cx);
            self.sync_route_dialog(token, window, cx);
            if let Some(scope) = self.settings.host_scope.as_mut()
                && let Some(snapshot) = &self.live_hosts.snapshot
                && scope.sync_host(&snapshot.hosts)
            {
                self.settings.open_menu = None;
            }
            self.sync_topology_toast();
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(revision: u64) -> Value {
        json!({
            "revision": revision,
            "hosts": [
                {
                    "id": "0123456789abcdef0123456789abcdef",
                    "name": "Studio Mac",
                    "systemName": "studio-mac.local",
                    "platform": "darwin",
                    "online": true,
                    "state": "online",
                    "version": "0.9.4",
                    "via": "lan",
                    "isSsh": false,
                    "lastOnlineAt": 1700000500000_i64
                },
                {
                    "id": "fedcba9876543210fedcba9876543210",
                    "name": "Build Box",
                    "platform": "linux",
                    "online": false,
                    "state": "offline",
                    "version": "0.9.3",
                    "via": "ssh",
                    "isSsh": true,
                    "sshTarget": "dev@build-box",
                    "lastOnlineAt": 1700000400000_i64
                }
            ],
            "pairing": null
        })
    }

    #[test]
    fn relay_update_never_falls_back_to_pairing_a_new_or_ineligible_computer() {
        let mut state = State::default();
        let snapshot: Snapshot = serde_json::from_value(sample_snapshot(7)).unwrap();
        let id = snapshot.hosts[0].id.clone();
        state.update_target = Some(id.clone());
        let request = |state: &State| state.link_request("K7M9-P4X2".to_owned());
        assert!(request(&state).is_none());
        state.apply_snapshot(snapshot.clone(), None);
        assert_eq!(
            request(&state),
            Some(
                json!({"action":"updateRelay","hostId":id,"expectedRevision":7,"link":"K7M9-P4X2"})
            )
        );
        for stop in [StopReason::Removed, StopReason::OtherAccount] {
            let mut changed = snapshot.clone();
            changed.hosts[0].stop_reason = Some(stop);
            state.apply_snapshot(changed, None);
            assert!(request(&state).is_none());
        }
        state.update_target = Some(snapshot.hosts[1].id.clone());
        assert!(request(&state).is_none());
        state.update_target = None;
        assert_eq!(
            request(&state),
            Some(json!({"action":"pair","link":"K7M9-P4X2"}))
        );
    }

    #[test]
    fn outbound_pairing_codes_do_not_relax_the_incoming_link_boundary() {
        for input in ["k7m9p4x2", "K7M9-P4X2", " k7m9  p4x2 ", "K7M9\u{2014}P4X2"] {
            assert_eq!(pairing_input(input).unwrap(), "K7M9-P4X2");
            assert!(validate_pairing_link(input).is_err());
        }
        for bad in [
            "K7M9-P4X",
            "K7M9-P4X20",
            "K7M9\nP4X2",
            "K7M9-P4XI",
            "K7M9-04X2",
            "K7M9-P4XL",
        ] {
            assert!(pairing_input(bad).is_err());
        }
    }

    #[test]
    fn pairing_link_validation_checks_prefix_and_fragment() {
        let valid_fragment = "A".repeat(MIN_PAIRING_FRAGMENT_CHARS);
        let valid = format!("  https://kettu.sh/pair#{valid_fragment}  ");
        assert_eq!(
            validate_pairing_link(&valid),
            Ok(format!("https://kettu.sh/pair#{valid_fragment}"))
        );

        assert_eq!(validate_pairing_link(""), Err(FormError::InvalidLink));
        assert_eq!(
            validate_pairing_link("https://example.com/pair#aaaa"),
            Err(FormError::InvalidLink)
        );
        assert_eq!(
            validate_pairing_link(&format!(
                "https://kettu.sh/pair#{}",
                "A".repeat(MIN_PAIRING_FRAGMENT_CHARS - 1)
            )),
            Err(FormError::InvalidLink)
        );
        assert_eq!(
            validate_pairing_link(&format!("https://kettu.sh/pair#{} space", "A".repeat(90))),
            Err(FormError::InvalidLink)
        );
    }

    #[test]
    fn snapshot_deserializes_identity_status_with_safe_defaults() {
        let default_snap: Snapshot = serde_json::from_value(sample_snapshot(1)).unwrap();
        assert!(!default_snap.identity.is_degraded());

        let mut plain = sample_snapshot(2);
        plain["identity"] = json!({
            "plainTextKey": true,
            "keyFailed": false,
            "degraded": true
        });
        let plain_snap: Snapshot = serde_json::from_value(plain).unwrap();
        assert!(plain_snap.identity.plain_text_key);
        assert!(!plain_snap.identity.key_failed);
        assert!(plain_snap.identity.is_degraded());

        let mut failed = sample_snapshot(3);
        failed["identity"] = json!({
            "plainTextKey": false,
            "keyFailed": true,
            "degraded": true
        });
        let failed_snap: Snapshot = serde_json::from_value(failed).unwrap();
        assert!(failed_snap.identity.key_failed);
        assert!(failed_snap.identity.is_degraded());
    }

    #[test]
    fn ssh_draft_validation_enforces_target_port_and_key_rules() {
        let ok = validate_ssh_draft(" lin@dev-box ", "2222", "/home/lin/.ssh/id_ed25519").unwrap();
        assert_eq!(ok.target, "lin@dev-box");
        assert_eq!(ok.ssh_port, Some(2222));
        assert_eq!(
            ok.identity_file.as_deref(),
            Some("/home/lin/.ssh/id_ed25519")
        );
        assert_eq!(
            ok.payload(),
            json!({
                "action": "addSsh",
                "target": "lin@dev-box",
                "sshPort": 2222,
                "identityFile": "/home/lin/.ssh/id_ed25519",
                "confirmedDeploy": true
            })
        );

        assert!(validate_ssh_draft("dev-box", "", "C:\\Users\\lin\\.ssh\\id_ed25519").is_ok());
        assert_eq!(
            validate_ssh_draft("", "", ""),
            Err(FormError::MissingSshTarget)
        );
        assert_eq!(
            validate_ssh_draft("-oProxyCommand=evil", "", ""),
            Err(FormError::InvalidSshTarget)
        );
        assert_eq!(
            validate_ssh_draft("dev box", "", ""),
            Err(FormError::InvalidSshTarget)
        );
        assert_eq!(
            validate_ssh_draft("dev-box", "0", ""),
            Err(FormError::InvalidSshPort)
        );
        assert_eq!(
            validate_ssh_draft("dev-box", "70000", ""),
            Err(FormError::InvalidSshPort)
        );
        assert_eq!(
            validate_ssh_draft("dev-box", "", "relative/id_ed25519"),
            Err(FormError::InvalidKeyFile)
        );
    }

    #[test]
    fn remove_confirmation_binds_to_snapshot_revision_and_known_host() {
        let snap1: Snapshot = serde_json::from_value(sample_snapshot(2)).unwrap();
        let confirm = PendingRemove {
            host_id: "0123456789abcdef0123456789abcdef".to_owned(),
            host_name: "Studio Mac".to_owned(),
            revision: 2,
        };
        assert!(confirm.still_valid_for(&snap1));
        assert_eq!(
            confirm.payload(),
            json!({
                "action": "remove",
                "hostId": "0123456789abcdef0123456789abcdef",
                "confirmed": true,
                "expectedRevision": 2
            })
        );

        // Stale revision invalidates staged removal.
        let snap2: Snapshot = serde_json::from_value(sample_snapshot(3)).unwrap();
        assert!(!confirm.still_valid_for(&snap2));

        // Unknown host invalidates staged removal even on matching revision.
        let unknown = PendingRemove {
            host_id: "unknown".to_owned(),
            host_name: "Ghost".to_owned(),
            revision: 2,
        };
        assert!(!unknown.still_valid_for(&snap1));
    }

    #[test]
    fn receive_enforces_tokens_revisions_and_clears_stale_confirm_on_conflict() {
        let mut state = State {
            pending: Some(Pending {
                id: 0,
                token: 5,
                kind: PendingKind::Load,
            }),
            ..Default::default()
        };

        // Wrong token and wrong row ignored.
        assert!(!state.receive(0, 99, Ok(sample_snapshot(1))));
        assert!(!state.receive(1, 5, Ok(sample_snapshot(1))));
        assert!(state.is_busy());

        // Matching reply applies snapshot.
        assert!(state.receive(0, 5, Ok(sample_snapshot(2))));
        assert!(!state.is_busy());
        assert_eq!(state.snapshot.as_ref().map(|s| s.revision), Some(2));
        assert!(
            state
                .online_host("0123456789abcdef0123456789abcdef")
                .is_some()
        );
        assert!(
            state
                .online_host("fedcba9876543210fedcba9876543210")
                .is_none()
        );
        assert!(state.online_host("unknown").is_none());

        // Older push ignored.
        assert!(!state.receive(0, 0, Ok(sample_snapshot(1))));
        assert_eq!(state.snapshot.as_ref().map(|s| s.revision), Some(2));

        // Newer push with pairing clears stale confirm_remove.
        state.confirm_remove = Some(PendingRemove {
            host_id: "0123456789abcdef0123456789abcdef".to_owned(),
            host_name: "Studio Mac".to_owned(),
            revision: 2,
        });
        let mut updated = sample_snapshot(3);
        updated["pairing"] = json!({
            "pairId": 1,
            "mode": "link",
            "phase": "confirm",
            "confirmCode": "482910"
        });
        assert!(state.receive(0, 0, Ok(updated)));
        assert!(state.confirm_remove.is_none());
        assert!(state.pairing_in_flight());

        // Conflict error clears confirm_remove while keeping existing snapshot visible.
        state.confirm_remove = Some(PendingRemove {
            host_id: "fedcba9876543210fedcba9876543210".to_owned(),
            host_name: "Build Box".to_owned(),
            revision: 3,
        });
        state.pending = Some(Pending {
            id: 0,
            token: 12,
            kind: PendingKind::Mutation(Some(ActionNotice::HostRemoved("Build Box".to_owned()))),
        });
        assert!(state.receive(0, 12, Err("conflict".to_owned())));
        assert!(state.confirm_remove.is_none());
        assert_eq!(state.last_error.as_deref(), Some("conflict"));
        assert!(state.last_notice.is_none());
        assert!(state.snapshot.is_some());
    }

    #[test]
    fn relay_discovery_deserializes_optionally_and_builds_direct_payloads() {
        // Visual fixtures without `relay` keep working cleanly.
        let legacy: Snapshot = serde_json::from_value(sample_snapshot(1)).unwrap();
        assert!(legacy.relay.is_none());
        assert!(relay_enable_payload(&legacy).is_none());
        assert!(relay_pair_payload(&legacy, "cand-opaque-1").is_none());

        let mut off_val = sample_snapshot(2);
        off_val["relay"] = json!({
            "state": "off",
            "enabled": false,
            "candidates": []
        });
        let off_snap: Snapshot = serde_json::from_value(off_val).unwrap();
        assert_eq!(
            relay_enable_payload(&off_snap),
            Some(json!({ "action": "enableRelay", "confirmed": true, "revision": 2 }))
        );
        assert!(relay_pair_payload(&off_snap, "cand-opaque-1").is_none());

        let mut ready_val = sample_snapshot(3);
        ready_val["relay"] = json!({
            "state": "ready",
            "enabled": true,
            "candidates": [
                { "id": "cand-opaque-1", "name": "Office Mac", "platform": "darwin" }
            ]
        });
        let ready_snap: Snapshot = serde_json::from_value(ready_val).unwrap();
        assert!(relay_enable_payload(&ready_snap).is_none());
        assert_eq!(
            relay_pair_payload(&ready_snap, "cand-opaque-1"),
            Some(json!({
                "action": "pairRelay",
                "candidateId": "cand-opaque-1",
                "confirmed": true,
                "revision": 3
            }))
        );
        assert!(relay_pair_payload(&ready_snap, "cand-missing").is_none());

        // Relay pairing in flight refuses starting a second candidate pairing.
        let mut pairing_val = sample_snapshot(4);
        pairing_val["relay"] = json!({
            "state": "ready",
            "enabled": true,
            "candidates": [
                { "id": "cand-opaque-1", "name": "Office Mac", "platform": "darwin" }
            ]
        });
        pairing_val["pairing"] = json!({
            "pairId": 7,
            "mode": "relay",
            "phase": "confirm",
            "confirmCode": "123456"
        });
        let pairing_snap: Snapshot = serde_json::from_value(pairing_val).unwrap();
        assert_eq!(
            pairing_snap.pairing.as_ref().map(|p| p.mode),
            Some(PairingMode::Relay)
        );
        assert!(relay_pair_payload(&pairing_snap, "cand-opaque-1").is_none());
    }

    #[test]
    fn snapshot_supports_wsl_connect_all_and_matched_pairing() {
        let mut raw = sample_snapshot(9);
        raw["hosts"].as_array_mut().unwrap().push(json!({
            "id": "dddddddddddddddddddddddddddddddd",
            "name": "Ubuntu-24.04",
            "platform": "linux",
            "online": false,
            "state": "offline",
            "version": "0.10.0",
            "via": "wsl",
            "isSsh": false,
            "wsl": { "distro": "Ubuntu-24.04", "startup": "on_demand", "managedRun": true },
            "wslPaused": "idle",
            "lastOnlineAt": null
        }));
        raw["pairing"] = json!({
            "pairId": 15,
            "mode": "relay",
            "phase": "confirm",
            "confirmCode": "482910",
            "matched": true
        });
        raw["wslAdds"] = json!([
            {
                "pairId": 16,
                "distro": "Debian",
                "startup": "on_launch",
                "phase": "working",
                "step": "installing",
                "version": "0.10.0"
            }
        ]);
        raw["connectAll"] = json!({
            "groupCode": "998877",
            "entries": [
                {
                    "candidateId": "cand-1",
                    "name": "Alpha",
                    "platform": "darwin",
                    "pairId": 20,
                    "phase": "confirm",
                    "confirmCode": "123456",
                    "matched": false
                }
            ]
        });

        let snap: Snapshot = serde_json::from_value(raw).unwrap();
        let wsl_host = snap.host("dddddddddddddddddddddddddddddddd").unwrap();
        assert!(!wsl_host.can_update_relay());
        assert_eq!(wsl_host.wsl.as_ref().unwrap().distro, "Ubuntu-24.04");
        assert!(wsl_host.wsl.as_ref().unwrap().managed_run);
        assert_eq!(wsl_host.wsl_paused, Some(wsl::WslPauseReason::Idle));
        assert!(snap.pairing.as_ref().unwrap().matched);
        assert_eq!(snap.wsl_adds.len(), 1);
        assert_eq!(
            snap.connect_all.as_ref().unwrap().group_code.as_deref(),
            Some("998877")
        );
    }
}
