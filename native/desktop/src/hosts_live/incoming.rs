//! Session-scoped hosting and mobile pairing. The full invitation only crosses
//! the private channel for QR rendering or an explicit clipboard copy.
mod data;
pub(crate) use data::client_tunnels::ClientTunnelsState;
mod device;
mod direct;
pub(super) use direct::direct_address;
mod pair;
mod pools;
mod power;
mod preview;
mod relay_edit;
mod view;

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AppContext as _, ClipboardItem, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::validate_pairing_link;
use crate::{Workbench, ui::Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HostState {
    Off,
    Listening,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FailReason {
    PortInUse,
    NotPermitted,
    AddressMissing,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum ListenTarget {
    Interface {
        interface: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        family: Option<String>,
    },
    Address {
        address: String,
    },
}

impl ListenTarget {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Interface {
                interface,
                family: Some(family),
            } => format!("{interface}/{family}"),
            Self::Interface {
                interface,
                family: None,
            } => interface.clone(),
            Self::Address { address } => address.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct DirectUnavailable {
    pub(crate) target: ListenTarget,
    pub(crate) reason: FailReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ListenChoice {
    pub(crate) name: String,
    pub(crate) addresses: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct SessionPath {
    pub(crate) via: String,
    #[serde(default)]
    pub(crate) relay: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceSession {
    pub(crate) device: String,
    pub(crate) via: String,
    #[serde(default)]
    pub(crate) relay: Option<String>,
    #[serde(default)]
    pub(crate) address: Option<String>,
    #[serde(default)]
    pub(crate) rtt: Option<u32>,
    #[serde(default)]
    pub(crate) since: i64,
    #[serde(default)]
    pub(crate) bytes_in: u64,
    #[serde(default)]
    pub(crate) bytes_out: u64,
    #[serde(default)]
    pub(crate) standby: Option<SessionPath>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairedDevice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    #[serde(default)]
    pub(crate) online: bool,
    #[serde(default)]
    pub(crate) other_account: bool,
    #[serde(default)]
    pub(crate) kind: String,
    pub(crate) model: Option<String>,
    pub(crate) last_connected_at: Option<i64>,
    pub(crate) added_at: Option<i64>,
}

const UNSEEN_DAYS: i64 = 90;
const UNSEEN_NOTICE_DAYS: i64 = 7;
const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// Whole days until an unseen paired device is automatically removed, within the 7-day notice window.
pub(super) fn days_to_removal(device: &PairedDevice, now_ms: i64) -> Option<i64> {
    let seen = device.last_connected_at.or(device.added_at)?;
    let left = seen
        .saturating_add(UNSEEN_DAYS * DAY_MS)
        .saturating_sub(now_ms);
    if left > UNSEEN_NOTICE_DAYS * DAY_MS {
        return None;
    }
    if left <= 0 {
        return Some(1);
    }
    Some(((left - 1) / DAY_MS + 1).max(1))
}

/// Whole days since a paired device last connected, or since it joined if never seen.
pub(super) fn days_unseen(device: &PairedDevice, now_ms: i64) -> Option<i64> {
    let seen = device.last_connected_at.or(device.added_at)?;
    Some((now_ms.saturating_sub(seen) / DAY_MS).max(0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InviteState {
    Waiting,
    Confirm,
    Added,
    Void,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingPairing {
    pub(crate) code_id: u64,
    pub(crate) request_id: Option<u64>,
    pub(crate) state: InviteState,
    #[serde(default)]
    link_revision: u64,
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    pub(crate) expires_at: Option<i64>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) platform: Option<String>,
    #[serde(default)]
    pub(crate) code: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) known: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Discovery {
    pub request_id: u64,
    pub name: String,
    pub platform: String,
    pub kind: String,
    pub code: String,
    pub device_confirmed: bool,
    pub approved: bool,
    pub expires_at: i64,
}

impl Discovery {
    fn can_approve(&self) -> bool {
        !self.approved && valid_verification_code(&self.code)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RelayNode {
    pub name: String,
    pub state: String,
    pub rtt: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RelayPool {
    pub slot: String,
    pub url: Option<String>,
    pub alias: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub web: bool,
    #[serde(default)]
    pub webhooks: Option<bool>,
    pub name: Option<String>,
    pub enabled: bool,
    pub state: String,
    pub connected: usize,
    pub rtt: Option<u32>,
    pub nodes: Vec<RelayNode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Relay {
    #[serde(default)]
    pub mode: pools::RoutingMode,
    pub pools: Vec<RelayPool>,
    #[serde(default, rename = "webhookRelayId")]
    pub webhook_relay_id: Option<String>,
    pub issue: Option<String>,
    pub discoverable: bool,
    pub listed: bool,
    pub measuring: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub named: bool,
    #[serde(default)]
    pub cloud: bool,
    #[serde(default)]
    pub direct_enabled: bool,
    #[serde(default)]
    pub web_enabled: bool,
    #[serde(default)]
    pub web_available: bool,
    #[serde(default)]
    pub web_error: bool,
    #[serde(default)]
    pub web_push_ready: bool,
    #[serde(default)]
    pub allow_user_forwards: bool,
    #[serde(default)]
    pub allow_lan_forwards: bool,
    #[serde(default)]
    pub inbox_confirm: bool,
    #[serde(default)]
    pub inbox_min_free: u64,
    #[serde(default)]
    pub inbox_custom_dir: bool,
    pub(super) data: Option<data::TransferStatus>,
    pub configured_port: Option<u16>,
    #[serde(default)]
    pub prevent_sleep: String,
    #[serde(default)]
    pub relay: Relay,
    pub discovery: Option<Discovery>,
    pub(crate) revision: u64,
    pub(crate) state: HostState,
    #[serde(default)]
    pub(crate) port: Option<u16>,
    #[serde(default)]
    pub(crate) reason: Option<FailReason>,
    #[serde(default)]
    pub(crate) plain_text_key: bool,
    #[serde(default)]
    pub(crate) addresses: Vec<String>,
    #[serde(default)]
    pub(crate) own_addresses: Vec<String>,
    #[serde(default)]
    pub(crate) listen: Option<Vec<ListenTarget>>,
    #[serde(default)]
    pub(crate) listen_on: Vec<String>,
    #[serde(default)]
    pub(crate) unavailable: Vec<DirectUnavailable>,
    #[serde(default)]
    pub(crate) sessions: Vec<DeviceSession>,
    #[serde(default)]
    pub(crate) devices: Vec<PairedDevice>,
    #[serde(default)]
    pub(crate) pairing: Option<IncomingPairing>,
}

impl Snapshot {
    pub(crate) fn discovery_request(&self, now: i64) -> Option<&Discovery> {
        self.discovery
            .as_ref()
            .filter(|q| self.enabled && q.request_id != 0 && q.expires_at > now)
    }

    fn account_pairing_hint(&self, t: Theme) -> Option<&'static str> {
        (self.enabled && self.cloud && self.relay.discoverable && self.relay.listed).then(|| {
            t.tr(
                "On your phone, select this computer in Add Computer using the same Kettu account. Match the six digits on both screens.",
                "手机登录同一 Kettu 账号后，在「添加电脑」中选择这台电脑，核对 6 位验证码并在两端确认。",
            )
        })
    }

    pub(crate) fn has_setting_row(&self, id: &str) -> bool {
        match id {
            "remote-devices" | "remote-topology" => self.enabled || !self.devices.is_empty(),
            _ if !self.enabled => false,
            "remote-direct-listen" => self.direct_enabled,
            "remote-inbox-recent" => self
                .data
                .as_ref()
                .is_some_and(data::TransferStatus::has_recent),
            "remote-lan-forwards" | "remote-forwards-active" | "remote-forwards-discovery" => {
                self.allow_user_forwards && self.data.is_some()
            }
            "remote-user-forwards"
            | "remote-inbox-dir"
            | "remote-inbox-confirm"
            | "remote-inbox-min-free" => self.data.is_some(),
            "remote-relay-regions" => {
                self.cloud
                    && self
                        .relay
                        .pools
                        .iter()
                        .any(|p| p.slot == "official" && p.enabled)
            }
            _ => true,
        }
    }

    fn relayed(&self) -> bool {
        self.relay
            .pools
            .iter()
            .any(|pool| pool.enabled && pool.connected > 0)
    }
    fn can_invite(&self) -> bool {
        self.enabled
            && (self.relayed() || self.state == HostState::Listening && !self.addresses.is_empty())
    }
    fn waiting(&self, id: u64, now: i64) -> bool {
        self.enabled
            && self.pairing.as_ref().is_some_and(|p| {
                p.code_id == id
                    && p.state == InviteState::Waiting
                    && p.expires_at.is_some_and(|t| t > now)
            })
    }

    fn current_link(&self, id: u64, revision: u64, now: i64) -> bool {
        self.waiting(id, now)
            && self
                .pairing
                .as_ref()
                .is_some_and(|p| p.link_revision == revision)
    }

    pub(crate) fn device(&self, device_id: &str) -> Option<&PairedDevice> {
        self.devices.iter().find(|d| d.id == device_id)
    }

    pub(crate) fn session(&self, device_id: &str) -> Option<&DeviceSession> {
        self.sessions.iter().find(|s| s.device == device_id)
    }
}

#[derive(Deserialize)]
struct ListenChoicesReply {
    choices: Vec<ListenChoice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopyLinkReply {
    #[serde(default)]
    link_revision: u64,
    code_id: u64,
    link: String,
    expires_at: i64,
    browser_index: Option<usize>,
    #[serde(default)]
    browsers: Vec<pair::BrowserTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingRevoke {
    pub(crate) device_id: String,
    pub(crate) device_name: String,
    pub(crate) revision: u64,
}

impl PendingRevoke {
    pub(crate) fn still_valid_for(&self, snapshot: &Snapshot) -> bool {
        snapshot.revision == self.revision
            && snapshot
                .device(&self.device_id)
                .is_some_and(|d| d.name == self.device_name)
    }

    pub(crate) fn payload(&self) -> Value {
        json!({
            "action": "revoke",
            "deviceId": self.device_id,
            "confirmed": true,
            "revision": self.revision,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionNotice {
    InviteCopied,
    DeviceRevoked(String),
    DeviceDisconnected(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::hosts_live) enum PendingKind {
    Load,
    ListenChoices,
    Mutation(Option<ActionNotice>),
    SaveName(String),
    SavePort(String),
    SaveRelay,
    AddAddress(String),
    Activity(String),
    RenameDevice(String),
    Invite,
    Display { code_id: u64 },
    Copy { code_id: u64 },
}

struct Pending {
    id: usize,
    token: u32,
    kind: PendingKind,
}

enum ReceiveOutcome {
    Ignored,
    Updated,
    WriteClipboard(String),
    RenderQr(CopyLinkReply),
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) snapshot: Option<Snapshot>,
    pending: Option<Pending>,
    pub(crate) failed: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) last_notice: Option<ActionNotice>,
    invite_after_start: bool,
    pub(crate) port_error: bool,
    ports_requested: bool,
    listen_choices: Option<Vec<ListenChoice>>,
    listen_choices_failed: bool,
    picking_listen: bool,
    listen_note: Option<&'static str>,
    address_input: Option<Entity<InputState>>,
    address_error: Option<&'static str>,
    pub(crate) port_input: Option<Entity<InputState>>,
    name_input: Option<Entity<InputState>>,
    name_error: bool,
    renaming_self: bool,
    detail: Option<device::Detail>,
    pub(crate) expanded_pool: Option<String>,
    relay_edit: Option<relay_edit::Editor>,
    device_page: usize,
    copied_address: Option<String>,
    power: power::Inhibitor,
    power_task: Option<gpui::Task<()>>,
    pair: pair::Panel,
    discovery_dialog: Option<pair::DiscoveryDialog>,
    inputs_locale_zh: Option<bool>,
    subscriptions: Vec<Subscription>,
    pub(crate) tunnels: ClientTunnelsState,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn needs_load(&self) -> bool {
        self.pending.is_none() && self.snapshot.is_none() && !self.failed
    }

    fn receive(
        &mut self,
        id: usize,
        token: u32,
        now_ms: i64,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        let pending_kind = if token == 0 {
            if id != 0 || (self.snapshot.is_none() && self.pending.is_none()) {
                return ReceiveOutcome::Ignored;
            }
            None
        } else {
            let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
                return ReceiveOutcome::Ignored;
            };
            Some(pending.kind)
        };

        if let Some(PendingKind::Activity(id)) = pending_kind {
            self.accept_activity(&id, result);
            return ReceiveOutcome::Updated;
        }
        if matches!(pending_kind, Some(PendingKind::ListenChoices)) {
            match result
                .ok()
                .and_then(|v| serde_json::from_value::<ListenChoicesReply>(v).ok())
            {
                Some(reply) => {
                    self.listen_choices = Some(reply.choices);
                    self.listen_choices_failed = false;
                }
                None => {
                    self.listen_choices_failed = true;
                }
            }
            return ReceiveOutcome::Updated;
        }
        if let Some(PendingKind::Display { code_id } | PendingKind::Copy { code_id }) = pending_kind
        {
            let display = matches!(pending_kind, Some(PendingKind::Display { .. }));
            return match result {
                Ok(data) => match serde_json::from_value::<CopyLinkReply>(data) {
                    Ok(reply) if reply.code_id == code_id => {
                        if reply.expires_at <= now_ms {
                            self.record_error("invite_expired".to_owned());
                            ReceiveOutcome::Updated
                        } else if !self.pair.open
                            || !self.snapshot.as_ref().is_some_and(|s| {
                                s.current_link(code_id, reply.link_revision, now_ms)
                            })
                        {
                            ReceiveOutcome::Updated
                        } else if !self.pair.accepts(&reply) {
                            self.record_error("request_failed".to_owned());
                            ReceiveOutcome::Updated
                        } else if display {
                            ReceiveOutcome::RenderQr(reply)
                        } else {
                            self.last_error = None;
                            self.last_notice = Some(ActionNotice::InviteCopied);
                            ReceiveOutcome::WriteClipboard(reply.link)
                        }
                    }
                    _ => {
                        self.record_error("request_failed".to_owned());
                        ReceiveOutcome::Updated
                    }
                },
                Err(code) => {
                    self.record_error(code);
                    ReceiveOutcome::Updated
                }
            };
        }

        let completed_notice = match pending_kind {
            Some(PendingKind::Mutation(notice)) => notice,
            _ => None,
        };

        let snapshot = match result {
            Ok(data) => match serde_json::from_value::<Snapshot>(data) {
                Ok(snapshot) if snapshot.revision > 0 => snapshot,
                _ => {
                    self.record_error("request_failed".to_owned());
                    return ReceiveOutcome::Updated;
                }
            },
            Err(code) => {
                self.record_error(code);
                return ReceiveOutcome::Updated;
            }
        };

        if self
            .snapshot
            .as_ref()
            .is_some_and(|current| snapshot.revision <= current.revision)
        {
            return if token == 0 {
                ReceiveOutcome::Ignored
            } else {
                ReceiveOutcome::Updated
            };
        }

        if token != 0 {
            self.last_error = None;
        }
        self.apply_snapshot(snapshot, completed_notice);
        ReceiveOutcome::Updated
    }

    fn record_error(&mut self, code: String) {
        self.last_notice = None;
        self.last_error = Some(code);
        if self.snapshot.is_none() {
            self.failed = true;
        }
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, notice: Option<ActionNotice>) {
        if !snapshot.enabled
            || !snapshot.allow_user_forwards
            || self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.configured_port != snapshot.configured_port)
        {
            self.ports_requested = false;
        }
        if snapshot.listen.is_some() {
            self.picking_listen = false;
        }
        if let Some(old) = &self.snapshot {
            if old.listen != snapshot.listen {
                self.listen_note = None;
            }
            if old.pairing.as_ref().map(|p| p.link_revision)
                != snapshot.pairing.as_ref().map(|p| p.link_revision)
            {
                self.pair.clear_code();
                if matches!(self.last_notice, Some(ActionNotice::InviteCopied)) {
                    self.last_notice = None;
                }
            }
            if snapshot.addresses != old.addresses {
                self.copied_address = None;
            }
        }
        self.pair.sync(&snapshot);
        self.snapshot = Some(snapshot);
        self.failed = false;
        if notice.is_some() {
            self.last_notice = notice;
        }
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn valid_verification_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn parse_optional_port(raw: &str) -> Result<Option<u16>, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 5 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    match trimmed.parse::<u16>() {
        Ok(port) if port >= 1024 => Ok(Some(port)),
        _ => Err(()),
    }
}

pub(crate) fn start_payload(port: Option<u16>) -> Value {
    match port {
        Some(p) => json!({ "action": "start", "confirmed": true, "port": p }),
        None => json!({ "action": "start", "confirmed": true }),
    }
}

pub(crate) fn direct_failure_message(t: Theme, s: &Snapshot) -> String {
    let reason = s.reason.unwrap_or(FailReason::Other);
    if reason == FailReason::AddressMissing {
        if s.listen.as_ref().is_some_and(Vec::is_empty) {
            return t
                .setting("remote.status.cannotListenHint.nothing_picked")
                .to_owned();
        }
        if !s.unavailable.is_empty() {
            let targets = s
                .unavailable
                .iter()
                .map(|entry| entry.target.label())
                .collect::<Vec<_>>()
                .join(", ");
            return t
                .setting("remote.status.cannotListenHint.address_missing")
                .replace("{{targets}}", &targets);
        }
    }
    fail_reason_message(t, reason, s.port)
}

pub(crate) fn session_via_label(t: Theme, via: &str) -> &'static str {
    match via {
        "lan-direct" => t.setting("remote.topology.path.lan"),
        "direct" => t.setting("remote.topology.path.direct"),
        "p2p" => t.setting("remote.topology.path.p2p"),
        "ssh" => t.setting("remote.topology.path.ssh"),
        "own-relay" => t.setting("remote.topology.path.own"),
        "official-relay" => t.setting("remote.topology.path.official"),
        "community-relay" => t.setting("remote.topology.path.community"),
        "main-relay" => t.setting("remote.topology.path.main"),
        _ => t.setting("remote.topology.path.direct"),
    }
}

pub(crate) fn session_via_short(t: Theme, via: &str) -> &'static str {
    match via {
        "lan-direct" => t.setting("remote.topology.short.lan"),
        "direct" => t.setting("remote.topology.short.direct"),
        "p2p" => t.setting("remote.topology.short.p2p"),
        "ssh" => t.setting("remote.topology.short.ssh"),
        "own-relay" => t.setting("remote.topology.short.own"),
        "official-relay" => t.setting("remote.topology.short.official"),
        "community-relay" => t.setting("remote.topology.short.community"),
        "main-relay" => t.setting("remote.topology.short.main"),
        _ => t.setting("remote.topology.short.direct"),
    }
}

pub(crate) fn fail_reason_message(t: Theme, reason: FailReason, port: Option<u16>) -> String {
    match reason {
        FailReason::AddressMissing => t.tr(
            "The selected listen address is no longer available. Choose another address and retry.",
            "所选监听地址已不可用，请选择其他地址后重试。",
        ).to_owned(),
        FailReason::PortInUse => {
            if let Some(p) = port {
                if t.zh {
                    format!("端口 {p} 已被占用，无法开启直连监听。请更换端口后重试。")
                } else {
                    format!(
                        "Port {p} is already in use. Choose another port and retry to enable direct hosting."
                    )
                }
            } else {
                t.tr(
                    "The selected port is already in use. Choose another port and retry.",
                    "所选端口已被占用，请更换端口后重试。",
                )
                .to_owned()
            }
        }
        FailReason::NotPermitted => t
            .tr(
                "This system did not allow listening on the requested port. Pick a higher port (above 1024) or check firewall permissions.",
                "系统拒绝监听该端口，请换用高位端口（1024 以上）或检查防火墙权限后重试。",
            )
            .to_owned(),
        FailReason::Other => t
            .tr(
                "Could not start the TCP listener. Check your network and try again.",
                "直连端口监听失败，请检查网络后重试。",
            )
            .to_owned(),
    }
}

pub(crate) fn void_reason_message(t: Theme, reason: Option<&str>) -> &'static str {
    match reason {
        Some("expired") => t.tr(
            "This invite expired. Create a new invite when you are ready to pair another device.",
            "此邀请已过期。需要配对新设备时可重新生成邀请。",
        ),
        Some("attempts") => t.tr(
            "This invite was invalidated after too many failed attempts. Create a new invite.",
            "因失败尝试次数过多，此邀请已失效，请重新生成邀请。",
        ),
        Some("rejected") => t.tr(
            "You rejected the pairing request. Create a new invite to try again.",
            "已拒绝本次配对请求。如需重试请重新生成邀请。",
        ),
        Some("closed") => t.tr("This invite was cancelled.", "已取消本次邀请。"),
        Some("replaced") => t.tr(
            "This invite was replaced by a newer one.",
            "此邀请已被新邀请替换。",
        ),
        Some("stopped") => t.tr(
            "Access or connection settings changed. Create a new invite.",
            "远程访问或连接设置已更改，请重新生成邀请。",
        ),
        _ => t.tr(
            "This invite is no longer active. Create a new invite to pair a device.",
            "此邀请已失效，请重新生成邀请。",
        ),
    }
}

pub(crate) fn safe_error_message(t: Theme, code: &str) -> &'static str {
    match code {
        "invite_expired" => t.tr(
            "That invitation has expired. Create a new one.",
            "该邀请已过期，请重新生成邀请。",
        ),
        "conflict" => t.tr(
            "Local hosting state changed before your action completed. Refresh and try again.",
            "本机托管状态在操作完成前已变化，请刷新核对后再试。",
        ),
        "not_found" => t.tr(
            "That invite or paired device is no longer active. Refresh to update.",
            "该邀请或已配对设备已不存在，请刷新查看最新状态。",
        ),
        "session_busy" => t.tr(
            "Another hosting action is already in progress. Please wait a moment.",
            "另一项本机托管操作正在进行中，请稍候。",
        ),
        "invalid_request" | "unexpected_field" => t.tr(
            "Check the name, port or relay link and try again.",
            "请检查设备名、端口或中继链接后重试。",
        ),
        "auth_required" => t.tr(
            "The relay refused its access key. Copy a current relay link and try again.",
            "中继拒绝了访问密钥，请复制最新的中继链接后重试。",
        ),
        "operation_restricted" | "unsupported_op" | "agent_unavailable" => t.tr(
            "This operation is unavailable. Check your connections and secure storage.",
            "当前操作不可用，请检查连接和系统安全存储。",
        ),
        "host_start_failed" => t.tr(
            "Could not start remote access. Check the identity store and connection settings.",
            "无法启动远程访问，请检查本机身份存储和连接设置。",
        ),
        _ => t.tr(
            "Could not complete the local hosting request.",
            "无法完成远程访问操作。",
        ),
    }
}

pub(crate) fn device_platform_label(platform: &str) -> &str {
    match platform {
        "ios" => "iOS",
        "android" => "Android",
        other => super::platform_label(other),
    }
}

pub(crate) fn device_platform_icon(platform: &str) -> &'static str {
    match platform {
        "ios" => "AppleMark",
        "android" | "harmonyos" | "mobile" => "SmartPhone01Icon",
        other => super::platform_icon(other),
    }
}

pub(crate) fn format_invite_expiry(t: Theme, expires_at_ms: Option<i64>, now_ms: i64) -> String {
    let Some(expires_at) = expires_at_ms else {
        return t.tr("Active invite", "邀请有效").to_owned();
    };
    let rem_ms = expires_at.saturating_sub(now_ms);
    if rem_ms <= 0 {
        return t.tr("Expired", "已过期").to_owned();
    }
    let secs = rem_ms.saturating_add(999) / 1000;
    let mins = secs / 60;
    let rem_secs = secs % 60;
    if mins > 0 {
        if t.zh {
            format!("约剩余 {mins} 分 {rem_secs:02} 秒")
        } else {
            format!("{mins}m {rem_secs:02}s left")
        }
    } else if t.zh {
        format!("约剩余 {rem_secs} 秒")
    } else {
        format!("{rem_secs}s left")
    }
}

impl Workbench {
    pub(crate) fn load_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.needs_load() && self.services_ready() {
            self.request_hosting(json!({ "action": "status" }), PendingKind::Load, cx);
        }
    }

    pub(crate) fn refresh_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.last_notice = None;
        self.request_hosting(json!({ "action": "status" }), PendingKind::Load, cx);
    }

    pub(super) fn load_listen_choices(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.listen_choices_failed = false;
        self.request_hosting(
            json!({ "action": "listenChoices" }),
            PendingKind::ListenChoices,
            cx,
        );
    }

    pub(super) fn ensure_listen_choices(&mut self, cx: &mut Context<Self>) {
        let state = &self.live_hosts.incoming;
        if self.live.is_none()
            || state.is_busy()
            || state.listen_choices.is_some()
            || state.listen_choices_failed
        {
            return;
        }
        let needs = state.picking_listen
            || state
                .snapshot
                .as_ref()
                .is_some_and(|s| s.enabled && s.direct_enabled && s.listen.is_some());
        if needs {
            self.load_listen_choices(cx);
        }
    }

    fn sync_hosting_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        previous: Option<(String, Option<u16>)>,
        saved: Option<PendingKind>,
    ) {
        let state = &mut self.live_hosts.incoming;
        let Some(s) = &state.snapshot else { return };
        let t = self.theme;
        let placeholder = t.setting("remote.direct.port.unset");
        if state.inputs_locale_zh != Some(t.zh) {
            state.inputs_locale_zh = Some(t.zh);
            if let Some(input) = &state.address_input {
                input.update(cx, |v, cx| {
                    v.set_placeholder(t.setting("remote.direct.own.placeholder"), window, cx)
                });
            }
            if let Some(input) = &state.port_input {
                input.update(cx, |v, cx| v.set_placeholder(placeholder, window, cx));
            }
        }
        let port = s.configured_port.map(|p| p.to_string()).unwrap_or_default();
        if let Some(ent) = &state.port_input {
            let input = ent.read(cx);
            let restore = match &saved {
                Some(PendingKind::SavePort(raw)) => input.value().as_str() == raw,
                _ => previous.as_ref().is_some_and(|(_, p)| {
                    *p != s.configured_port
                        && input.value().as_str() == p.map(|n| n.to_string()).unwrap_or_default()
                }),
            };
            if restore && !input.is_composing() {
                state.port_error = false;
                ent.update(cx, |input, cx| input.set_value(port, window, cx));
            }
        } else {
            let ent = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .validate(|v, _| v.chars().count() <= 5)
                    .default_value(port)
            });
            state.subscriptions.push(cx.subscribe_in(
                &ent,
                window,
                |app, input, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        app.live_hosts.incoming.port_error =
                            parse_optional_port(&input.read(cx).value()).is_err();
                        cx.notify();
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. }
                        if !input.read(cx).is_composing() =>
                    {
                        app.save_hosting_port(window, cx)
                    }
                    _ => {}
                },
            ));
            state.port_input = Some(ent);
        }
        let name = s.name.clone();
        state.sync_address_input(t, window, cx, &saved);
        if let Some(ent) = &state.name_input {
            let input = ent.read(cx);
            let restore = match &saved {
                Some(PendingKind::SaveName(raw)) => input.value().as_str() == raw,
                _ => previous
                    .as_ref()
                    .is_some_and(|(n, _)| n != &name && input.value().as_str() == n),
            };
            if restore && !input.is_composing() {
                state.name_error = false;
                ent.update(cx, |input, cx| input.set_value(name, window, cx));
            }
        } else {
            let ent = cx.new(|cx| InputState::new(window, cx).default_value(name));
            state.subscriptions.push(cx.subscribe_in(
                &ent,
                window,
                |app, input, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Change => {
                        app.live_hosts.incoming.name_error = false;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                        app.save_hosting_name(cx)
                    }
                    _ => {}
                },
            ));
            state.name_input = Some(ent);
        }
    }

    pub(crate) fn configure_hosting(
        &mut self,
        field: &str,
        value: Value,
        slot: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return self.preview_hosting_change(field, &value, slot, cx);
        }
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() || state.snapshot.is_none() {
            return;
        }
        state.last_notice = None;
        let mut data = json!({"action":"configure","field":field,"value":value,"confirmed":true});
        if matches!(
            field,
            "pool" | "move" | "relayMode" | "removeRelay" | "updateRelay" | "addRelay"
        ) && let Some(snapshot) = &state.snapshot
        {
            data["revision"] = json!(snapshot.revision);
        }
        if let Some(slot) = slot {
            data["slot"] = json!(slot);
        }
        let pending = match (field, &state.name_input, &state.port_input) {
            ("addRelay" | "updateRelay", _, _) => PendingKind::SaveRelay,
            ("name", Some(input), _) => PendingKind::SaveName(input.read(cx).value().to_string()),
            ("addAddress", _, _) if let Some(input) = &state.address_input => {
                PendingKind::AddAddress(input.read(cx).value().to_string())
            }
            ("port", _, Some(input)) => PendingKind::SavePort(input.read(cx).value().to_string()),
            _ => PendingKind::Mutation(None),
        };
        self.request_hosting(data, pending, cx);
    }

    fn save_hosting_name(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        let Some(input) = &state.name_input else {
            return;
        };
        if input.read(cx).is_composing() || state.is_busy() {
            return;
        }
        let name = input.read(cx).value().trim().to_owned();
        if name.chars().count() > 64 || name.chars().any(char::is_control) {
            state.name_error = true;
            cx.notify();
            return;
        }
        state.name_error = false;
        if state.snapshot.as_ref().is_some_and(|s| s.name == name) {
            state.renaming_self = false;
            cx.notify();
            return;
        }
        self.configure_hosting("name", json!((!name.is_empty()).then_some(name)), None, cx);
    }

    pub(crate) fn connect_phone(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return self.hosting_needs_service(cx);
        }
        let state = &self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        if state.snapshot.as_ref().is_some_and(|s| s.enabled) {
            self.create_live_hosting_invite(cx);
        } else {
            self.live_hosts.incoming.invite_after_start = true;
            self.start_live_hosting(cx);
        }
    }

    pub(crate) fn start_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.last_error = None;
        if self
            .live_hosts
            .incoming
            .port_input
            .as_ref()
            .is_some_and(|ent| ent.read(cx).is_composing())
        {
            return;
        }
        let raw_port = self
            .live_hosts
            .incoming
            .port_input
            .as_ref()
            .map_or_else(String::new, |ent| ent.read(cx).value().to_string());
        let Ok(port) = parse_optional_port(&raw_port) else {
            self.live_hosts.incoming.port_error = true;
            self.live_hosts.incoming.invite_after_start = false;
            cx.notify();
            return;
        };
        self.live_hosts.incoming.port_error = false;
        self.request_hosting(start_payload(port), PendingKind::Mutation(None), cx);
    }

    pub(crate) fn stop_live_hosting(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        self.live_hosts.incoming.invite_after_start = false;
        self.request_hosting(json!({ "action": "stop" }), PendingKind::Mutation(None), cx);
    }

    pub(crate) fn create_live_hosting_invite(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let Some(snapshot) = state.snapshot.as_ref().filter(|s| s.enabled) else {
            return;
        };
        state.pair.begin();
        state.last_notice = None;
        if !snapshot.can_invite() {
            state.pair.awaiting_route = true;
            cx.notify();
            return;
        }
        self.request_hosting(json!({ "action": "invite" }), PendingKind::Invite, cx);
    }

    pub(crate) fn copy_live_hosting_invite(&mut self, code_id: u64, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let active = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .is_some_and(|p| p.code_id == code_id && p.state == InviteState::Waiting);
        if !active {
            return;
        }
        let Some(request) = self.hosting_link_request("copy", code_id) else {
            return;
        };
        self.request_hosting(request, PendingKind::Copy { code_id }, cx);
    }

    pub(crate) fn cancel_live_hosting_invite(&mut self, code_id: u64, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let active = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .is_some_and(|p| {
                p.code_id == code_id
                    && matches!(p.state, InviteState::Waiting | InviteState::Confirm)
            });
        if !active {
            return;
        }
        self.request_hosting(
            json!({ "action": "cancel", "codeId": code_id }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn answer_live_hosting_invite(
        &mut self,
        code_id: u64,
        request_id: u64,
        accept: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        if !self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .and_then(|s| s.pairing.as_ref())
            .is_some_and(|p| {
                p.code_id == code_id
                    && p.request_id == Some(request_id)
                    && p.state == InviteState::Confirm
                    && !p.approved
                    && (!accept || p.code.as_deref().is_some_and(valid_verification_code))
            })
        {
            return;
        }
        self.request_hosting(
            json!({ "action": "answer", "codeId": code_id, "requestId": request_id, "accept": accept }),
            PendingKind::Mutation(None),
            cx,
        );
    }

    pub(crate) fn stage_disconnect_hosting_device(
        &mut self,
        device_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            return;
        };
        if !snapshot.enabled {
            return;
        }
        let Some(device) = snapshot.device(&device_id) else {
            return;
        };
        let name = device.name.clone();
        let revision = snapshot.revision;
        let t = self.theme;
        self.settings.request_confirmation(
            t.setting("remote.topology.disconnect.deviceTitle")
                .replace("{{name}}", &name),
            t.setting("remote.topology.disconnect.deviceBody"),
            t.setting("remote.topology.disconnect.confirm"),
            window,
            cx,
            move |this, _, cx| {
                let state = &mut this.live_hosts.incoming;
                if state.is_busy()
                    || !state.snapshot.as_ref().is_some_and(|s| {
                        s.enabled && s.revision == revision && s.device(&device_id).is_some()
                    })
                {
                    state.record_error("conflict".into());
                    cx.notify();
                    return;
                }
                this.request_hosting(
                    json!({
                        "action": "disconnectDevice",
                        "deviceId": device_id,
                        "confirmed": true,
                        "revision": revision,
                    }),
                    PendingKind::Mutation(Some(ActionNotice::DeviceDisconnected(name.clone()))),
                    cx,
                );
            },
        );
        self.live_hosts.incoming.last_error = None;
        self.live_hosts.incoming.last_notice = None;
        cx.notify();
    }

    pub(crate) fn stage_revoke_hosting_device(
        &mut self,
        device_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            return;
        };
        let Some(device) = snapshot.device(&device_id) else {
            return;
        };
        let confirm = PendingRevoke {
            device_id: device.id.clone(),
            device_name: device.name.clone(),
            revision: snapshot.revision,
        };
        let t = self.theme;
        self.settings.request_confirmation(
            t.setting("remote.device.remove.title")
                .replace("{{name}}", &device.name),
            t.setting("remote.device.remove.body"),
            t.setting("remote.device.remove.confirm"),
            window,
            cx,
            move |this, _, cx| this.confirm_revoke_hosting_device(confirm, cx),
        );
        self.live_hosts.incoming.last_error = None;
        self.live_hosts.incoming.last_notice = None;
        cx.notify();
    }

    fn confirm_revoke_hosting_device(&mut self, confirm: PendingRevoke, cx: &mut Context<Self>) {
        let Some(snapshot) = self.live_hosts.incoming.snapshot.as_ref() else {
            self.live_hosts.incoming.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        };
        if self.live_hosts.incoming.is_busy() || !confirm.still_valid_for(snapshot) {
            self.live_hosts.incoming.last_error = Some("conflict".to_owned());
            cx.notify();
            return;
        }
        let notice = ActionNotice::DeviceRevoked(confirm.device_name.clone());
        self.request_hosting(confirm.payload(), PendingKind::Mutation(Some(notice)), cx);
    }

    pub(crate) fn dismiss_hosting_error(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn dismiss_hosting_notice(&mut self, cx: &mut Context<Self>) {
        if self.live_hosts.incoming.last_notice.take().is_some() {
            cx.notify();
        }
    }

    pub(in crate::hosts_live) fn request_hosting(
        &mut self,
        data: Value,
        kind: PendingKind,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return self.hosting_needs_service(cx);
        }
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        // Hosting service is profile-scoped and always uses id = 0.
        if let Some(token) = self.send_service("hosting", 0, data, cx) {
            self.live_hosts.incoming.pending = Some(Pending { id: 0, token, kind });
            self.live_hosts.incoming.failed = false;
            self.live_hosts.incoming.last_error = None;
        } else {
            self.live_hosts
                .incoming
                .record_error("request_failed".to_owned());
        }
        cx.notify();
    }

    pub(crate) fn receive_hosting(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id == 0
            && token == 0
            && let Ok(event) = &result
            && event.get("event").and_then(Value::as_str) == Some("deviceJoined")
        {
            self.notify_joined_device(event, window, cx);
            return;
        }
        if self.receive_hosting_short(id, token, &result, cx) {
            return;
        }
        // Only normalize the value the user submitted. A relay latency update
        // or a late acknowledgement must not replace a newer draft.
        let saved = self
            .live_hosts
            .incoming
            .pending
            .as_ref()
            .filter(|pending| pending.id == id && pending.token == token && result.is_ok())
            .map(|pending| pending.kind.clone());
        let previous = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .map(|s| (s.name.clone(), s.configured_port));
        match self
            .live_hosts
            .incoming
            .receive(id, token, now_unix_ms(), result)
        {
            ReceiveOutcome::Ignored => return,
            ReceiveOutcome::Updated => cx.notify(),
            ReceiveOutcome::RenderQr(reply) => self.prepare_hosting_qr(reply, cx),
            ReceiveOutcome::WriteClipboard(link) => {
                // Write directly to clipboard once without persisting link anywhere in State or UI.
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                cx.notify();
            }
        }
        if let Some(PendingKind::SaveName(ref raw)) = saved
            && self
                .live_hosts
                .incoming
                .name_input
                .as_ref()
                .is_some_and(|input| input.read(cx).value().as_str() == raw)
        {
            self.live_hosts.incoming.renaming_self = false;
        }
        if matches!(saved, Some(PendingKind::SaveRelay))
            && self.live_hosts.incoming.last_error.is_none()
        {
            self.clear_relay_editor(window, cx);
        }
        self.sync_device_detail(&saved, cx);
        self.sync_hosting_inputs(window, cx, previous, saved);
        self.sync_hosting_power(cx);
        self.sync_hosting_panel(window, cx);
        self.notify_hosting_changes(window, cx);
        self.sync_topology_toast();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(revision: u64, state: &str) -> Value {
        json!({
            "revision": revision,
            "state": state,
            "port": 44123,
            "plainTextKey": false,
            "addresses": ["192.168.1.20:44123"],
            "devices": [
                {
                    "id": "dev-1",
                    "name": "Alice MacBook",
                    "platform": "darwin",
                    "online": true
                }
            ],
            "pairing": null
        })
    }

    #[test]
    fn account_discovery_only_approves_a_live_request_with_six_digits() {
        let mut data = sample_snapshot(1, "off");
        data["enabled"] = json!(true);
        data["discovery"] = json!({
            "requestId": 18, "name": "Phone", "kind": "ios", "platform": "iOS",
            "code": "012345", "expiresAt": 500, "approved": false, "deviceConfirmed": false
        });
        let mut snap: Snapshot = serde_json::from_value(data).unwrap();
        assert!(snap.discovery_request(499).unwrap().can_approve());
        assert!(snap.discovery_request(500).is_none());
        let request = snap.discovery.as_mut().unwrap();
        request.device_confirmed = true;
        assert!(request.can_approve());
        request.approved = true;
        assert!(!request.can_approve());
        request.approved = false;
        request.code = "12X345".into();
        assert!(!request.can_approve());
        request.request_id = 0;
        assert!(snap.discovery_request(499).is_none());
        snap.discovery.as_mut().unwrap().request_id = 19;
        snap.enabled = false;
        assert!(snap.discovery_request(499).is_none());
    }

    #[test]
    fn start_and_revoke_payloads_enforce_explicit_confirmation_and_revision() {
        assert_eq!(
            start_payload(None),
            json!({ "action": "start", "confirmed": true })
        );
        assert_eq!(
            start_payload(Some(44123)),
            json!({ "action": "start", "confirmed": true, "port": 44123 })
        );
        assert_eq!(parse_optional_port(""), Ok(None));
        assert_eq!(parse_optional_port("44123"), Ok(Some(44123)));
        assert_eq!(parse_optional_port("0"), Err(()));
        assert_eq!(parse_optional_port("1023"), Err(()));
        assert_eq!(parse_optional_port("1024"), Ok(Some(1024)));
        assert_eq!(parse_optional_port("70000"), Err(()));
        assert_eq!(parse_optional_port("010024"), Err(()));

        let snap: Snapshot = serde_json::from_value(sample_snapshot(2, "listening")).unwrap();
        let confirm = PendingRevoke {
            device_id: "dev-1".to_owned(),
            device_name: "Alice MacBook".to_owned(),
            revision: 2,
        };
        assert!(confirm.still_valid_for(&snap));
        assert_eq!(
            confirm.payload(),
            json!({
                "action": "revoke",
                "deviceId": "dev-1",
                "confirmed": true,
                "revision": 2
            })
        );
        let newer: Snapshot = serde_json::from_value(sample_snapshot(3, "listening")).unwrap();
        assert!(!confirm.still_valid_for(&newer));
    }

    #[test]
    fn relay_only_pairing_displays_only_the_current_invitation() {
        let mut state = State::default();
        let mut data = sample_snapshot(4, "off");
        data["enabled"] = json!(true);
        data["addresses"] = json!([]);
        data["relay"] = json!({"pools":[{"slot":"community","enabled":true,"state":"connected","connected":1,"nodes":[]}],"measuring":false,"discoverable":true,"listed":true});
        data["pairing"] = json!({"state":"waiting","codeId":8,"expiresAt":10000});
        state.apply_snapshot(serde_json::from_value(data).unwrap(), None);
        assert!(state.snapshot.as_ref().unwrap().can_invite());
        state.pair.begin();
        let reply = json!({"link":format!("https://kettu.sh/pair#{}", "B".repeat(160)),"codeId":8,"expiresAt":10000});
        let request = |state: &mut State, kind: PendingKind| {
            state.pending = Some(Pending {
                id: 0,
                token: 3,
                kind,
            });
            state.receive(0, 3, 9900, Ok(reply.clone()))
        };
        assert!(matches!(
            request(&mut state, PendingKind::Display { code_id: 8 }),
            ReceiveOutcome::RenderQr(_)
        ));
        assert!(matches!(
            request(&mut state, PendingKind::Copy { code_id: 8 }),
            ReceiveOutcome::WriteClipboard(_)
        ));
        state.pair.open = false;
        assert!(matches!(
            request(&mut state, PendingKind::Copy { code_id: 8 }),
            ReceiveOutcome::Updated
        ));
        state.pair.begin();
        // Authorization can replace a LAN-only link while keeping the same code.
        let old = state.snapshot.as_mut().unwrap().pairing.as_mut().unwrap();
        old.link_revision += 1;
        assert!(matches!(
            request(&mut state, PendingKind::Display { code_id: 8 }),
            ReceiveOutcome::Updated
        ));
        assert!(matches!(
            request(&mut state, PendingKind::Copy { code_id: 8 }),
            ReceiveOutcome::Updated
        ));
        state
            .snapshot
            .as_mut()
            .unwrap()
            .pairing
            .as_mut()
            .unwrap()
            .link_revision = 0;
        state
            .snapshot
            .as_mut()
            .unwrap()
            .pairing
            .as_mut()
            .unwrap()
            .code_id = 9;
        assert!(matches!(
            request(&mut state, PendingKind::Display { code_id: 8 }),
            ReceiveOutcome::Updated
        ));
    }

    #[test]
    fn receive_handles_ordering_copy_expiry_and_stale_revoke() {
        let mut state = State {
            pending: Some(Pending {
                id: 0,
                token: 3,
                kind: PendingKind::Load,
            }),
            ..Default::default()
        };

        // Wrong token and non-zero id ignored.
        assert!(matches!(
            state.receive(0, 99, 1_000, Ok(sample_snapshot(1, "off"))),
            ReceiveOutcome::Ignored
        ));
        assert!(matches!(
            state.receive(1, 3, 1_000, Ok(sample_snapshot(1, "off"))),
            ReceiveOutcome::Ignored
        ));

        // Matching reply loads snapshot; older push is ignored.
        assert!(matches!(
            state.receive(0, 3, 1_000, Ok(sample_snapshot(2, "listening"))),
            ReceiveOutcome::Updated
        ));
        assert!(matches!(
            state.receive(0, 0, 1_000, Ok(sample_snapshot(1, "off"))),
            ReceiveOutcome::Ignored
        ));

        // Expired copy reply refuses clipboard write and reports invite_expired.
        state.pending = Some(Pending {
            id: 0,
            token: 4,
            kind: PendingKind::Copy { code_id: 7 },
        });
        assert!(matches!(
            state.receive(
                0,
                4,
                5_000,
                Ok(json!({ "codeId": 7, "link": "invalid", "expiresAt": 4_000 }))
            ),
            ReceiveOutcome::Updated
        ));
        assert_eq!(state.last_error.as_deref(), Some("invite_expired"));

        // Mismatched codeId or invalid link is rejected.
        state.pending = Some(Pending {
            id: 0,
            token: 5,
            kind: PendingKind::Copy { code_id: 7 },
        });
        assert!(matches!(
            state.receive(
                0,
                5,
                1_000,
                Ok(json!({ "codeId": 8, "link": "not-valid", "expiresAt": 9_000 }))
            ),
            ReceiveOutcome::Updated
        ));
        assert_eq!(state.last_error.as_deref(), Some("request_failed"));

        // Newer push invalidates stale revoke confirmation.
        let pending = PendingRevoke {
            device_id: "dev-1".to_owned(),
            device_name: "Alice MacBook".to_owned(),
            revision: 2,
        };
        assert!(matches!(
            state.receive(0, 0, 1_000, Ok(sample_snapshot(3, "off"))),
            ReceiveOutcome::Updated
        ));
        assert!(!pending.still_valid_for(state.snapshot.as_ref().unwrap()));
    }

    #[test]
    fn listen_choices_sessions_and_address_missing_messages_deserialize_cleanly() {
        let mut data = sample_snapshot(5, "failed");
        data["enabled"] = json!(true);
        data["directEnabled"] = json!(true);
        data["reason"] = json!("address_missing");
        data["listen"] = json!([{ "interface": "tailscale0" }, { "address": "100.64.0.9" }]);
        data["unavailable"] = json!([
            { "target": { "interface": "tailscale0" }, "reason": "address_missing" }
        ]);
        data["sessions"] = json!([
            {
                "device": "dev-1",
                "via": "lan-direct",
                "address": "192.168.1.55",
                "rtt": 4,
                "since": 1000,
                "bytesIn": 120,
                "bytesOut": 340,
                "standby": { "via": "official-relay", "relay": "https://relay.example.com" }
            }
        ]);
        let snap: Snapshot = serde_json::from_value(data).unwrap();
        assert_eq!(snap.listen.as_ref().unwrap().len(), 2);
        assert_eq!(snap.session("dev-1").and_then(|s| s.rtt), Some(4));
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert!(direct_failure_message(t, &snap).contains("tailscale0"));
        let mut empty_pick = snap.clone();
        empty_pick.listen = Some(Vec::new());
        assert_eq!(
            direct_failure_message(t, &empty_pick),
            t.setting("remote.status.cannotListenHint.nothing_picked")
        );

        let mut state = State {
            pending: Some(Pending {
                id: 0,
                token: 9,
                kind: PendingKind::ListenChoices,
            }),
            ..Default::default()
        };
        assert!(matches!(
            state.receive(
                0,
                9,
                1_000,
                Ok(json!({ "choices": [{ "name": "en0", "addresses": ["192.168.1.10"] }] }))
            ),
            ReceiveOutcome::Updated
        ));
        assert_eq!(state.listen_choices.as_ref().unwrap()[0].name, "en0");
    }

    #[test]
    fn paired_device_other_account_and_unseen_removal_window_match_upstream() {
        let day = DAY_MS;
        let now = 1_800_000_000_000i64;
        let fresh: PairedDevice = serde_json::from_value(json!({
            "id": "dev-fresh",
            "name": "Fresh Phone",
            "platform": "iOS 18",
            "online": false,
            "otherAccount": true,
            "addedAt": now - 10 * day,
            "lastConnectedAt": now - 2 * day
        }))
        .unwrap();
        assert!(fresh.other_account);
        assert_eq!(days_to_removal(&fresh, now), None);
        assert_eq!(days_unseen(&fresh, now), Some(2));

        let stale: PairedDevice = serde_json::from_value(json!({
            "id": "dev-stale",
            "name": "Old Tablet",
            "platform": "Android 15",
            "online": false,
            "addedAt": now - 100 * day,
            "lastConnectedAt": now - 86 * day
        }))
        .unwrap();
        assert!(!stale.other_account);
        assert_eq!(days_to_removal(&stale, now), Some(4));
        assert_eq!(days_unseen(&stale, now), Some(86));

        let overdue = PairedDevice {
            last_connected_at: Some(now - 95 * day),
            ..stale
        };
        assert_eq!(days_to_removal(&overdue, now), Some(1));
    }
}
