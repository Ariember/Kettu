//! Wire types, JSON builders, and strict validators for the Kettu remote host
//! protocol, grounded in `src/shared/remote/{protocol,device,address,relay,
//! relay-regions,discovery,p2p,channel,streams}.ts` and `src/shared/port-rpc.ts`.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::transport::transfer::MAX_SAFE_JS_INT;

/// Newest remote channel protocol version supported.
pub const PROTOCOL_VERSION: u32 = 4;
/// Oldest remote channel protocol version still spoken.
pub const MIN_PROTOCOL_VERSION: u32 = 1;
/// First protocol version supporting session resume, acks, pace, and resync.
pub const RESUME_VERSION: u32 = 2;
/// First protocol version supporting connection-scoped `ping` and `pong`.
pub const KEEPALIVE_VERSION: u32 = 3;

/// Default host retention window (ms) for resuming a dropped session.
pub const RESUME_MS: u64 = 60_000;
/// Host retention window (ms) for a device using background pacing.
pub const BACKGROUND_RESUME_MS: u64 = 5 * 60_000;
/// Patch pacing interval (ms) requested when backgrounded.
pub const BACKGROUND_PACE_MS: u64 = 1_000;
/// Maximum patch pacing interval (ms) allowed.
pub const MAX_PACE_MS: u64 = 10_000;

/// Maximum time (ms) a known host has to send `welcome` after `hello`.
pub const WELCOME_TIMEOUT_MS: u64 = 15_000;
/// Maximum time (ms) a promoted standby has to answer with `welcome`.
pub const PROMOTE_TIMEOUT_MS: u64 = 5_000;
/// Retry interval (ms) for `other_account` hosts.
pub const TURNED_AWAY_MS: u64 = 10 * 60_000;
/// Retry interval (ms) for `update_host` hosts.
pub const MAX_RETRY_MS: u64 = 60_000;

/// Maximum decrypted/inflated channel message size (32 MiB), matching `MAX_MESSAGE`.
pub const MAX_CHANNEL_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum stream bytes carried in a single Noise transport frame (65535 - 16 - 3 - 4).
pub const BYTES_PER_FRAME: usize = 65_512;

pub const MAX_CLIENT_FIELD: usize = 64;
pub const MAX_HOST_FIELD: usize = 256;
pub const MAX_ACCOUNT_ID: usize = 128;
pub const MAX_FEATURES: usize = 16;
pub const MAX_WELCOME_ADDRESSES: usize = 64;
pub const DEVICE_NAME_CHARS: usize = 64;
pub const MAX_NAME_INPUT: usize = 1_024;
pub const MAX_REGIONS: usize = 8;
pub const MAX_ENABLED_OWN_RELAYS: usize = 5;
pub const PREFERRED_REGIONS: usize = 2;
pub const MAX_OWN_RELAY_NAME: usize = 64;
pub const MAX_REGION_NAME: usize = 64;
pub const MAX_REGION_PAYLOAD: usize = 64 * 1024;
pub const MAX_P2P_SDP: usize = 16 * 1024;
pub const MAX_P2P_CANDIDATE: usize = 512;
pub const MAX_PRE_ADOPT_QUEUE: usize = 1_000;
pub const MAX_TERMINALS_RESTARTED_IDS: usize = 128;
pub const MAX_ERROR_MESSAGE_BYTES: usize = 1_024;
pub const MAX_ERROR_DATA_BYTES: usize = 16 * 1024;

pub const DISCOVERY_NONCE_BYTES: usize = 32;
pub const MIN_GROUP_HOSTS: usize = 2;
pub const MAX_GROUP_HOSTS: usize = 16;
pub const GROUP_ID_BYTES: usize = 16;

const PAIR_CODE_CONTEXT: &[u8] = b"kettu-pair-code/1";

// Channel feature tokens matching `src/shared/remote/{protocol,streams,data-lane,p2p,relay-regions}.ts`.
pub const BROWSER_FEATURE: &str = "browser";
pub const IMAGE_REFS_FEATURE: &str = "image-refs";
pub const PATCH_IMAGE_REFS_FEATURE: &str = "patch-image-refs";
pub const TOOL_DIGESTS_FEATURE: &str = "tool-digests";
pub const TOOL_OUTPUT_APPEND_FEATURE: &str = "tool-output-append";
pub const STRUCTURED_DIFF_FEATURE: &str = "structured-diff";
pub const RESPONSE_STREAM_FEATURE: &str = "response-stream";
pub const REGIONS_CHANNEL_FEATURE: &str = "relay-regions";
pub const STANDBY_FEATURE: &str = "standby";
pub const BYTES_FEATURE: &str = "bytes";
pub const DATA_LANE_FEATURE: &str = "data-lane";
pub const FILE_TRANSFER_FEATURE: &str = "file-transfer";
pub const HOST_FS_FEATURE: &str = "host-fs";
pub const P2P_FEATURE: &str = "p2p";
pub const P2P_DATA_FEATURE: &str = "p2p-data";
pub const ACCOUNT_ATTACH_FEATURE: &str = "account-attach";
pub const LOAD_FEATURE: &str = "load";
pub const SESSION_LIST_DELTA_FEATURE: &str = "session-list-delta";
pub const ARCHIVED_SESSIONS_LAZY_FEATURE: &str = "archived-sessions-lazy";
pub const DEVICE_LIST_WATCH_FEATURE: &str = "device-list-watch";
pub const SESSION_SCOPE_FEATURE: &str = "session-scope";
pub const SESSION_AUTHORIZED_ROOT_FEATURE: &str = "session-authorized-root";
pub const SESSION_EXISTING_WORKTREE_FEATURE: &str = "session-existing-worktree";
pub const MANUAL_UNREAD_FEATURE: &str = "manual-unread";

/// Default desktop `hello.features` list mirroring `HostClient.hello()` in `src/remote-host/client.ts`.
pub fn desktop_hello_features(browser: bool, regions_channel: bool) -> Vec<String> {
    let mut features = Vec::with_capacity(8);
    if browser {
        features.push(BROWSER_FEATURE.to_string());
    }
    features.push(IMAGE_REFS_FEATURE.to_string());
    features.push(PATCH_IMAGE_REFS_FEATURE.to_string());
    features.push(TOOL_DIGESTS_FEATURE.to_string());
    features.push(TOOL_OUTPUT_APPEND_FEATURE.to_string());
    features.push(STRUCTURED_DIFF_FEATURE.to_string());
    features.push(RESPONSE_STREAM_FEATURE.to_string());
    if regions_channel {
        features.push(REGIONS_CHANNEL_FEATURE.to_string());
    }
    features
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolRange {
    pub min: u32,
    pub max: u32,
}

impl Default for ProtocolRange {
    fn default() -> Self {
        Self {
            min: MIN_PROTOCOL_VERSION,
            max: PROTOCOL_VERSION,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub kind: String,
    pub version: String,
    pub platform: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelloRole {
    Control,
    Data,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StandbyRequest {
    Keep,
    Join,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingDeviceHello {
    pub name: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRequest {
    pub token: String,
    pub received: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    #[serde(rename = "type")]
    pub kind: String,
    pub protocol: ProtocolRange,
    pub client: ClientInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<HelloRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<PairingDeviceHello>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standby: Option<StandbyRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Hello {
    /// Builds a control-lane `hello` matching `HostClient.hello()`.
    pub fn control(
        client: ClientInfo,
        features: Vec<String>,
        account: Option<String>,
        resume: Option<ResumeRequest>,
        standby: Option<StandbyRequest>,
    ) -> Self {
        let kept_features = features
            .into_iter()
            .take(MAX_FEATURES)
            .filter(|f| is_client_field(f))
            .collect::<Vec<_>>();
        let kept_account = account.filter(|a| is_account_id(a));
        let kept_standby = if resume.is_some() { standby } else { None };
        Self {
            kind: "hello".to_string(),
            protocol: ProtocolRange::default(),
            client,
            role: None,
            device: None,
            features: (!kept_features.is_empty()).then_some(kept_features),
            resume,
            standby: kept_standby,
            account: kept_account,
        }
    }

    /// Builds a pairing `hello` with normalized `device: { name, model }`.
    pub fn pairing(
        client: ClientInfo,
        features: Vec<String>,
        account: Option<String>,
        device_name: &str,
        model: &str,
    ) -> Self {
        let mut hello = Self::control(client, features, account, None, None);
        let name = normalize_device_name(device_name).unwrap_or_else(|| "Oinas".to_string());
        let kept_model = if is_device_model(model) {
            model.to_string()
        } else {
            String::new()
        };
        hello.device = Some(PairingDeviceHello {
            name,
            model: kept_model,
        });
        hello
    }

    /// Builds a data-lane `hello` (`role: "data"`), omitting `resume` and `device`.
    pub fn data_lane(client: ClientInfo, features: Vec<String>, account: Option<String>) -> Self {
        let mut hello = Self::control(client, features, account, None, None);
        hello.role = Some(HelloRole::Data);
        hello
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectAddress {
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayGroup {
    Official,
    Community,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelayRoutingMode {
    Priority,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayPolicy {
    pub mode: RelayRoutingMode,
    pub order: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnRelayEndpoint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRelay {
    pub id: String,
    pub urls: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<OwnRelayEndpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owns: Option<Vec<OwnRelayEndpoint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<RelayGroup>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<RelayPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeHost {
    pub name: String,
    pub platform: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WelcomeDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WelcomeResumed {
    pub request: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WelcomeDaemonClientInfo {
    pub kind: String,
    pub name: String,
    pub os: String,
    pub arch: String,
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeDaemon {
    pub own_relay_only: bool,
    pub client_info: WelcomeDaemonClientInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    pub protocol: u32,
    pub host: WelcomeHost,
    pub features: Vec<String>,
    pub role: String,
    pub device: WelcomeDevice,
    pub terminal: bool,
    pub addresses: Vec<DirectAddress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay: Option<HostRelay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed: Option<WelcomeResumed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<WelcomeDaemon>,
}

impl Welcome {
    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.iter().any(|item| item == feature)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosingReason {
    UpdateClient,
    UpdateHost,
    Invalid,
    Removed,
    Rejected,
    RemoteOff,
    Stopping,
    Unavailable,
    Busy,
    CoolingDown,
    OtherAccount,
}

impl ClosingReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpdateClient => "update_client",
            Self::UpdateHost => "update_host",
            Self::Invalid => "invalid",
            Self::Removed => "removed",
            Self::Rejected => "rejected",
            Self::RemoteOff => "remote_off",
            Self::Stopping => "stopping",
            Self::Unavailable => "unavailable",
            Self::Busy => "busy",
            Self::CoolingDown => "cooling_down",
            Self::OtherAccount => "other_account",
        }
    }

    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "update_client" => Some(Self::UpdateClient),
            "update_host" => Some(Self::UpdateHost),
            "invalid" => Some(Self::Invalid),
            "removed" => Some(Self::Removed),
            "rejected" => Some(Self::Rejected),
            "remote_off" => Some(Self::RemoteOff),
            "stopping" => Some(Self::Stopping),
            "unavailable" => Some(Self::Unavailable),
            "busy" => Some(Self::Busy),
            "cooling_down" => Some(Self::CoolingDown),
            "other_account" => Some(Self::OtherAccount),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortErrorCode {
    InvalidParams,
    UnknownMethod,
    Unsupported,
    NotFound,
    Busy,
    Restricted,
    Forbidden,
    TerminalNotAllowed,
    AgentUnavailable,
    AuthRequired,
    AgentError,
    GitError,
    Conflict,
    HostRestarted,
    WindowRevoked,
    Unavailable,
    HostOffline,
    HostUnknown,
    Timeout,
    Internal,
}

impl PortErrorCode {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "invalid_params" => Some(Self::InvalidParams),
            "unknown_method" => Some(Self::UnknownMethod),
            "unsupported" => Some(Self::Unsupported),
            "not_found" => Some(Self::NotFound),
            "busy" => Some(Self::Busy),
            "restricted" => Some(Self::Restricted),
            "forbidden" => Some(Self::Forbidden),
            "terminal_not_allowed" => Some(Self::TerminalNotAllowed),
            "agent_unavailable" => Some(Self::AgentUnavailable),
            "auth_required" => Some(Self::AuthRequired),
            "agent_error" => Some(Self::AgentError),
            "git_error" => Some(Self::GitError),
            "conflict" => Some(Self::Conflict),
            "host_restarted" => Some(Self::HostRestarted),
            "window_revoked" => Some(Self::WindowRevoked),
            "unavailable" => Some(Self::Unavailable),
            "host_offline" => Some(Self::HostOffline),
            "host_unknown" => Some(Self::HostUnknown),
            "timeout" => Some(Self::Timeout),
            "internal" => Some(Self::Internal),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidParams => "invalid_params",
            Self::UnknownMethod => "unknown_method",
            Self::Unsupported => "unsupported",
            Self::NotFound => "not_found",
            Self::Busy => "busy",
            Self::Restricted => "restricted",
            Self::Forbidden => "forbidden",
            Self::TerminalNotAllowed => "terminal_not_allowed",
            Self::AgentUnavailable => "agent_unavailable",
            Self::AuthRequired => "auth_required",
            Self::AgentError => "agent_error",
            Self::GitError => "git_error",
            Self::Conflict => "conflict",
            Self::HostRestarted => "host_restarted",
            Self::WindowRevoked => "window_revoked",
            Self::Unavailable => "unavailable",
            Self::HostOffline => "host_offline",
            Self::HostUnknown => "host_unknown",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortError {
    pub code: PortErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl PortError {
    pub fn new(code: PortErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            log: None,
            data: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(PortErrorCode::Internal, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(PortErrorCode::Unavailable, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(PortErrorCode::Timeout, message)
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            json!({
                "code": self.code.as_str(),
                "message": &self.message,
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedRegionList {
    pub key: String,
    pub payload: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRegionRtt {
    pub id: String,
    pub rtt: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayRegionsMessage {
    pub list: SignedRegionList,
    pub regions: Vec<HostRegionRtt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayPreferMessage {
    pub regions: Vec<String>,
    pub list: SignedRegionList,
}

impl RelayPreferMessage {
    pub fn to_json(&self) -> Value {
        json!({
            "type": "relay.prefer",
            "regions": &self.regions,
            "list": &self.list,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayOwnPrimary {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    pub rtt: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayOwnEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    pub rtt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayOwnMessage {
    pub own: Option<RelayOwnPrimary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owns: Option<Vec<RelayOwnEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<RelayGroup>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<RelayPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairGroup {
    pub id: String,
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum P2pSignal {
    #[serde(rename = "p2p.offer")]
    Offer { id: String, sdp: String },
    #[serde(rename = "p2p.answer")]
    Answer { id: String, sdp: String },
    #[serde(rename = "p2p.candidate")]
    Candidate {
        id: String,
        candidate: String,
        mid: String,
    },
    #[serde(rename = "p2p.close")]
    Close {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl P2pSignal {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Computes `pair-commit` digest (`base64url(sha256(nonce))`), matching `discovery.ts`.
pub fn pair_commit_digest(nonce: &[u8; DISCOVERY_NONCE_BYTES]) -> String {
    let digest = Sha256::digest(nonce);
    URL_SAFE_NO_PAD.encode(digest)
}

/// Computes the 6-digit discovery confirmation code matching `pairCode()` in `discovery.ts`.
pub fn pair_code(
    handshake_hash: &[u8],
    host_nonce: &[u8; DISCOVERY_NONCE_BYTES],
    device_nonce: &[u8; DISCOVERY_NONCE_BYTES],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(PAIR_CODE_CONTEXT);
    hasher.update(handshake_hash);
    hasher.update(host_nonce);
    hasher.update(device_nonce);
    let digest = hasher.finalize();
    let number = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    format!("{:06}", number % 1_000_000)
}

/// Builds `{ type: "pair-commit", commit, group? }`.
pub fn pair_commit_json(commit: &str, group: Option<&PairGroup>) -> Value {
    match group {
        Some(g) => json!({ "type": "pair-commit", "commit": commit, "group": g }),
        None => json!({ "type": "pair-commit", "commit": commit }),
    }
}

/// Builds `{ type: "pair-reveal", nonce }`.
pub fn pair_reveal_json(nonce: &str) -> Value {
    json!({ "type": "pair-reveal", "nonce": nonce })
}

/// Builds `{ type: "pair-confirm" }`.
pub fn pair_confirm_json() -> Value {
    json!({ "type": "pair-confirm" })
}

/// Builds `{ type: "ping" }`.
pub fn ping_json() -> Value {
    json!({ "type": "ping" })
}

/// Builds `{ type: "pong" }`.
pub fn pong_json() -> Value {
    json!({ "type": "pong" })
}

/// Builds `{ type: "ack", received }`.
pub fn ack_json(received: u64) -> Value {
    json!({ "type": "ack", "received": received })
}

/// Builds `{ type: "pace", ms }` clamped to `0..=MAX_PACE_MS`.
pub fn pace_json(ms: u64) -> Value {
    json!({ "type": "pace", "ms": ms.min(MAX_PACE_MS) })
}

/// Builds `{ type: "rename", name }`.
pub fn rename_json(name: &str) -> Value {
    json!({ "type": "rename", "name": name })
}

/// Builds `{ type: "standby.promote", received }`.
pub fn standby_promote_json(received: u64) -> Value {
    json!({ "type": "standby.promote", "received": received })
}

/// Builds `{ type: "closing", reason }`.
pub fn closing_json(reason: ClosingReason) -> Value {
    json!({ "type": "closing", "reason": reason.as_str() })
}

/// Builds `{ type: "stream.cancel", stream, error? }`.
pub fn stream_cancel_json(stream: u32, error: Option<&PortError>) -> Value {
    match error {
        Some(err) => json!({ "type": "stream.cancel", "stream": stream, "error": err.to_json() }),
        None => json!({ "type": "stream.cancel", "stream": stream }),
    }
}

/// Builds `{ type: "stream.end", stream }`.
pub fn stream_end_json(stream: u32) -> Value {
    json!({ "type": "stream.end", "stream": stream })
}

/// Builds `{ type: "stream.open", stream, size }`.
pub fn stream_open_json(stream: u32, size: u64) -> Value {
    json!({ "type": "stream.open", "stream": stream, "size": size })
}

// ---------------------------------------------------------------------------
// Primitive field validators matching `src/shared/remote/*.ts`
// ---------------------------------------------------------------------------

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn has_c0_c1_control(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x0000..=0x001f | 0x007f..=0x009f))
}

pub fn is_device_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_client_field(s: &str) -> bool {
    let len = utf16_len(s);
    len > 0 && len <= MAX_CLIENT_FIELD
}

pub fn is_host_field(s: &str) -> bool {
    let len = utf16_len(s);
    len > 0 && len <= MAX_HOST_FIELD
}

pub fn is_account_id(s: &str) -> bool {
    let len = utf16_len(s);
    len > 0 && len <= MAX_ACCOUNT_ID && !has_c0_c1_control(s)
}

pub fn is_token_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_client_id(s: &str) -> bool {
    is_token_id(s)
}

pub fn is_resume_token(s: &str) -> bool {
    is_token_id(s)
}

pub fn is_device_model(s: &str) -> bool {
    s.is_empty() || (is_client_field(s) && !s.chars().any(|c| c < ' '))
}

pub fn is_relay_host_id(s: &str) -> bool {
    s.len() == 26 && s.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
}

pub fn is_own_relay_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

pub fn is_region_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn is_region_name(s: &str) -> bool {
    let len = utf16_len(s);
    len > 0 && len <= MAX_REGION_NAME && !has_c0_c1_control(s)
}

pub fn is_base64url(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn decode_base64url(s: &str) -> Option<Vec<u8>> {
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || s.len() % 4 == 1
    {
        return None;
    }
    URL_SAFE_NO_PAD.decode(s).ok()
}

pub fn is_pin(s: &str) -> bool {
    decode_base64url(s).is_some_and(|bytes| bytes.len() == 32)
}

/// Normalizes a device name matching `normalizeDeviceName()` in `src/shared/remote/device.ts`.
pub fn normalize_device_name(raw: &str) -> Option<String> {
    if utf16_len(raw) > MAX_NAME_INPUT {
        return None;
    }
    let filtered: String = raw
        .chars()
        .filter(|&c| c >= ' ' && c != '\u{007f}')
        .collect();
    let trimmed = filtered.trim();
    let cut: String = trimmed.chars().take(DEVICE_NAME_CHARS).collect();
    let final_name = cut.trim();
    if final_name.is_empty() {
        None
    } else {
        Some(final_name.to_string())
    }
}

pub fn is_direct_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    if host.contains(':') {
        return host
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
            && host.parse::<Ipv6Addr>().is_ok();
    }
    let labels: Vec<&str> = host.split('.').collect();
    let valid_labels = labels.iter().all(|label| {
        let b = label.as_bytes();
        !b.is_empty()
            && b.len() <= 63
            && b[0] != b'-'
            && b[b.len() - 1] != b'-'
            && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
    });
    let last_all_digits = labels
        .last()
        .is_some_and(|last| !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()));
    valid_labels && !last_all_digits
}

pub fn parse_safe_u64(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return (n <= MAX_SAFE_JS_INT).then_some(n);
    }
    if let Some(n) = value.as_i64() {
        return (n >= 0 && (n as u64) <= MAX_SAFE_JS_INT).then_some(n as u64);
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_JS_INT as f64
    {
        return Some(f as u64);
    }
    None
}

pub fn parse_safe_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return (n.unsigned_abs() <= MAX_SAFE_JS_INT).then_some(n);
    }
    if let Some(n) = value.as_u64() {
        return (n <= MAX_SAFE_JS_INT).then_some(n as i64);
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f.abs() <= MAX_SAFE_JS_INT as f64
    {
        return Some(f as i64);
    }
    None
}

fn parse_port_value(value: &Value) -> Option<u16> {
    let n = parse_safe_u64(value)?;
    if (1..=65_535).contains(&n) {
        Some(n as u16)
    } else {
        None
    }
}

fn parse_rtt_value(value: &Value) -> Option<u64> {
    let n = parse_safe_u64(value)?;
    (n <= 60_000).then_some(n)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedOrigin {
    scheme: &'static str,
    hostname: String,
    port: Option<u16>,
    canonical: String,
}

fn parse_origin_parts(raw: &str) -> Option<ParsedOrigin> {
    let (scheme, rest) = if let Some(rest) = raw.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = raw.strip_prefix("http://") {
        ("http", rest)
    } else {
        return None;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (hostname, port_str) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        let inner = &after_bracket[..close];
        let ip = inner.parse::<Ipv6Addr>().ok()?;
        let tail = &after_bracket[close + 1..];
        let port = if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':')?)
        };
        (format!("[{ip}]"), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        (host.to_ascii_lowercase(), Some(port))
    } else {
        (authority.to_ascii_lowercase(), None)
    };
    if !hostname.starts_with('[') && !is_direct_host(&hostname) {
        return None;
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let port = match port_str {
        None => None,
        Some(p) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let parsed = p.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            (parsed != default_port).then_some(parsed)
        }
    };
    let canonical = match port {
        Some(p) => format!("{scheme}://{hostname}:{p}"),
        None => format!("{scheme}://{hostname}"),
    };
    Some(ParsedOrigin {
        scheme,
        hostname,
        port,
        canonical,
    })
}

/// Returns the canonical `http`/`https` origin if `raw` is a valid origin URL without userinfo.
pub fn relay_origin(raw: &str) -> Option<String> {
    parse_origin_parts(raw).map(|parts| parts.canonical)
}

/// Returns true when `origin` is already canonical and equals `relay_origin(origin)`.
pub fn is_canonical_relay_origin(origin: &str) -> bool {
    relay_origin(origin).as_deref() == Some(origin)
}

/// Mirrors `trustedRelay(origin, main)` in `src/shared/remote/relay.ts`.
pub fn trusted_relay(origin: &str, main: &str) -> bool {
    let (Some(relay), Some(ours)) = (parse_origin_parts(origin), parse_origin_parts(main)) else {
        return false;
    };
    if relay.scheme != ours.scheme {
        return false;
    }
    if relay.hostname == ours.hostname && relay.port == ours.port {
        return true;
    }
    if ours.hostname.starts_with('[')
        || ours
            .hostname
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
    {
        return false;
    }
    let labels: Vec<&str> = ours.hostname.split('.').collect();
    if labels.len() < 3 {
        return false;
    }
    let suffix = format!(".{}", labels[1..].join("."));
    relay.hostname.ends_with(&suffix)
}

// ---------------------------------------------------------------------------
// Message parsers matching TS wire semantics
// ---------------------------------------------------------------------------

pub fn parse_direct_address(value: &Value) -> Option<DirectAddress> {
    let obj = value.as_object()?;
    let host = obj.get("host")?.as_str()?;
    let port = parse_port_value(obj.get("port")?)?;
    is_direct_host(host).then(|| DirectAddress {
        host: host.to_string(),
        port,
    })
}

pub fn parse_addresses(value: &Value) -> Vec<DirectAddress> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .take(MAX_WELCOME_ADDRESSES)
        .filter_map(parse_direct_address)
        .collect()
}

pub fn parse_closing(value: &Value) -> Option<ClosingReason> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "closing" {
        return None;
    }
    ClosingReason::from_wire(obj.get("reason")?.as_str()?)
}

pub fn parse_host_renamed(value: &Value) -> Option<String> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "host.renamed" {
        return None;
    }
    let name = obj.get("name")?.as_str()?;
    is_host_field(name).then(|| name.to_string())
}

pub fn parse_renamed(value: &Value) -> Option<String> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "renamed" {
        return None;
    }
    normalize_device_name(obj.get("name")?.as_str()?)
}

pub fn parse_terminal_access(value: &Value) -> Option<bool> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "terminal" {
        return None;
    }
    Some(obj.get("allowed").and_then(Value::as_bool) == Some(true))
}

pub fn parse_terminals_restarted(value: &Value) -> Option<Vec<String>> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "terminals.restarted" {
        return None;
    }
    let arr = obj.get("ids")?.as_array()?;
    let ids = arr
        .iter()
        .take(MAX_TERMINALS_RESTARTED_IDS)
        .filter_map(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .map(ToString::to_string)
        .collect();
    Some(ids)
}

fn parse_relay_group(value: &Value) -> Option<RelayGroup> {
    match value.as_str()? {
        "official" => Some(RelayGroup::Official),
        "community" => Some(RelayGroup::Community),
        _ => None,
    }
}

pub fn parse_relay_groups(value: &Value) -> Option<Vec<RelayGroup>> {
    let arr = value.as_array()?;
    let mut out = Vec::new();
    for entry in arr {
        if let Some(group) = parse_relay_group(entry)
            && !out.contains(&group)
        {
            out.push(group);
        }
    }
    Some(out)
}

fn is_policy_slot(slot: &str) -> bool {
    if slot == "official" || slot == "community" {
        return true;
    }
    if let Some(origin) = slot.strip_prefix("own:") {
        return !origin.is_empty() && is_canonical_relay_origin(origin);
    }
    false
}

pub fn parse_relay_policy(value: &Value) -> Option<RelayPolicy> {
    let obj = value.as_object()?;
    let mode = match obj.get("mode")?.as_str()? {
        "priority" => RelayRoutingMode::Priority,
        "auto" => RelayRoutingMode::Auto,
        _ => return None,
    };
    let arr = obj.get("order")?.as_array()?;
    let mut order = Vec::new();
    for item in arr.iter().take(16) {
        if let Some(slot) = item.as_str()
            && is_policy_slot(slot)
            && !order.iter().any(|existing| existing == slot)
        {
            order.push(slot.to_string());
        }
    }
    Some(RelayPolicy { mode, order })
}

fn parse_own_relay_endpoint(value: &Value) -> Option<OwnRelayEndpoint> {
    let obj = value.as_object()?;
    let url = obj.get("url")?.as_str()?;
    if !is_canonical_relay_origin(url) {
        return None;
    }
    let pin = obj
        .get("pin")
        .and_then(Value::as_str)
        .filter(|p| is_pin(p) && url.starts_with("https:"))
        .map(ToString::to_string);
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_own_relay_id(s))
        .map(ToString::to_string);
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && utf16_len(s) <= MAX_OWN_RELAY_NAME && !has_c0_c1_control(s))
        .map(ToString::to_string);
    Some(OwnRelayEndpoint {
        id,
        name,
        url: url.to_string(),
        pin,
    })
}

pub fn parse_host_relay(value: &Value) -> Option<HostRelay> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if !is_relay_host_id(id) {
        return None;
    }
    let raw_urls = obj.get("urls")?.as_array()?;
    let urls: Vec<String> = raw_urls
        .iter()
        .take(MAX_REGIONS * 2)
        .filter_map(Value::as_str)
        .filter(|u| is_canonical_relay_origin(u))
        .map(ToString::to_string)
        .collect();
    let pin = obj
        .get("pin")
        .and_then(Value::as_str)
        .filter(|p| is_pin(p) && urls.first().is_some_and(|u| u.starts_with("https:")))
        .map(ToString::to_string);
    let own_endpoint = obj.get("own").and_then(parse_own_relay_endpoint);
    let owns = obj.get("owns").and_then(Value::as_array).and_then(|arr| {
        let mut list: Vec<OwnRelayEndpoint> = Vec::new();
        for raw in arr {
            if list.len() >= MAX_ENABLED_OWN_RELAYS {
                break;
            }
            if let Some(ep) = parse_own_relay_endpoint(raw)
                && !list.iter().any(|existing| existing.url == ep.url)
            {
                list.push(ep);
            }
        }
        (!list.is_empty()).then_some(list)
    });
    let groups = obj.get("groups").and_then(parse_relay_groups);
    let policy = obj.get("policy").and_then(parse_relay_policy);
    let effective_own = own_endpoint.or_else(|| owns.as_ref().and_then(|l| l.first().cloned()));
    Some(HostRelay {
        id: id.to_string(),
        urls,
        pin,
        own: effective_own,
        owns,
        groups,
        policy,
    })
}

/// Parses `{ type: "relay", relay: HostRelay | null }` matching `parseRelayMoved`.
/// Returns `Some(None)` when `relay` is `null`, `Some(Some(relay))` when valid, or `None` otherwise.
pub fn parse_relay_moved(value: &Value) -> Option<Option<HostRelay>> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "relay" {
        return None;
    }
    let relay = obj.get("relay")?;
    if relay.is_null() {
        return Some(None);
    }
    parse_host_relay(relay).map(Some)
}

fn is_key_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 16
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn parse_signed_region_list(value: &Value) -> Option<SignedRegionList> {
    let obj = value.as_object()?;
    let key = obj.get("key")?.as_str()?;
    let payload = obj.get("payload")?.as_str()?;
    let signature = obj.get("signature")?.as_str()?;
    if !is_key_id(key)
        || payload.len() > MAX_REGION_PAYLOAD
        || !is_base64url(payload)
        || !is_base64url(signature)
    {
        return None;
    }
    Some(SignedRegionList {
        key: key.to_string(),
        payload: payload.to_string(),
        signature: signature.to_string(),
    })
}

pub fn parse_relay_regions(value: &Value) -> Option<RelayRegionsMessage> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "relay.regions" {
        return None;
    }
    let list = parse_signed_region_list(obj.get("list")?)?;
    let raw_regions = obj.get("regions")?.as_array()?;
    if raw_regions.len() > MAX_REGIONS {
        return None;
    }
    let mut regions: Vec<HostRegionRtt> = Vec::with_capacity(raw_regions.len());
    for entry in raw_regions {
        let row = entry.as_object()?;
        let id = row.get("id")?.as_str()?;
        if !is_region_id(id) {
            return None;
        }
        let rtt = match row.get("rtt")? {
            Value::Null => None,
            val => Some(parse_rtt_value(val)?),
        };
        if !regions.iter().any(|existing| existing.id == id) {
            regions.push(HostRegionRtt {
                id: id.to_string(),
                rtt,
            });
        }
    }
    Some(RelayRegionsMessage { list, regions })
}

fn parse_relay_own_entry(value: &Value, main: &str) -> Option<RelayOwnEntry> {
    let obj = value.as_object()?;
    let url = obj.get("url")?.as_str()?;
    if !is_canonical_relay_origin(url) || trusted_relay(url, main) {
        return None;
    }
    let rtt = match obj.get("rtt")? {
        Value::Null => None,
        val => Some(parse_rtt_value(val)?),
    };
    let pin = match obj.get("pin") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if is_pin(s) && url.starts_with("https:") {
                Some(s.to_string())
            } else {
                return None;
            }
        }
    };
    let connected = match obj.get("connected") {
        None => None,
        Some(v) => Some(v.as_bool()?),
    };
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_own_relay_id(s))
        .map(ToString::to_string);
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| is_region_name(s))
        .map(ToString::to_string);
    Some(RelayOwnEntry {
        id,
        name,
        url: url.to_string(),
        pin,
        rtt,
        connected,
    })
}

pub fn parse_relay_own(value: &Value, main: &str) -> Option<RelayOwnMessage> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "relay.own" {
        return None;
    }
    let own = match obj.get("own")? {
        Value::Null => None,
        val => {
            let parsed = parse_relay_own_entry(val, main)?;
            Some(RelayOwnPrimary {
                url: parsed.url,
                pin: parsed.pin,
                rtt: parsed.rtt,
            })
        }
    };
    let owns = match obj.get("owns") {
        None => None,
        Some(v) => {
            let arr = v.as_array()?;
            let mut list: Vec<RelayOwnEntry> = Vec::new();
            for raw in arr.iter().take(MAX_ENABLED_OWN_RELAYS) {
                let entry = parse_relay_own_entry(raw, main)?;
                if !list.iter().any(|existing| existing.url == entry.url) {
                    list.push(entry);
                }
            }
            Some(list)
        }
    };
    let groups = match obj.get("groups") {
        None => None,
        Some(v) => Some(parse_relay_groups(v)?),
    };
    let policy = match obj.get("policy") {
        None => None,
        Some(v) => Some(parse_relay_policy(v)?),
    };
    Some(RelayOwnMessage {
        own,
        owns,
        groups,
        policy,
    })
}

fn parse_welcome_daemon(value: &Value) -> Option<WelcomeDaemon> {
    let obj = value.as_object()?;
    let own_relay_only = obj.get("ownRelayOnly")?.as_bool()?;
    let info = obj.get("clientInfo")?.as_object()?;
    if info.get("kind")?.as_str()? != "daemon" {
        return None;
    }
    let name = info.get("name")?.as_str()?;
    let name_len = utf16_len(name);
    if name_len == 0 || name_len > 100 {
        return None;
    }
    let os = info.get("os")?.as_str()?;
    let arch = info.get("arch")?.as_str()?;
    if !is_client_field(os) || !is_client_field(arch) {
        return None;
    }
    let version = match info.get("version")? {
        Value::Null => None,
        Value::String(s) if is_client_field(s) => Some(s.clone()),
        _ => return None,
    };
    let user = match info.get("user") {
        None => None,
        Some(Value::String(s)) if is_client_field(s) => Some(s.clone()),
        _ => return None,
    };
    Some(WelcomeDaemon {
        own_relay_only,
        client_info: WelcomeDaemonClientInfo {
            kind: "daemon".to_string(),
            name: name.to_string(),
            os: os.to_string(),
            arch: arch.to_string(),
            version,
            user,
        },
    })
}

/// Parses and validates a `hello` message matching `parseHello()` in `protocol.ts`.
pub fn parse_hello(value: &Value) -> Option<Hello> {
    let obj = value.as_object()?;
    if let Some(account_val) = obj.get("account")
        && !account_val.as_str().is_some_and(is_account_id)
    {
        return None;
    }
    let role = match obj.get("role") {
        None => None,
        Some(Value::String(s)) if s == "control" => Some(HelloRole::Control),
        Some(Value::String(s)) if s == "data" => Some(HelloRole::Data),
        _ => return None,
    };
    if obj.get("type")?.as_str()? != "hello" {
        return None;
    }
    let proto_obj = obj.get("protocol")?.as_object()?;
    let min_u64 = parse_safe_u64(proto_obj.get("min")?)?;
    let max_u64 = parse_safe_u64(proto_obj.get("max")?)?;
    if min_u64 < 1
        || max_u64 < min_u64
        || min_u64 > u64::from(u32::MAX)
        || max_u64 > u64::from(u32::MAX)
    {
        return None;
    }
    let client_obj = obj.get("client")?.as_object()?;
    let kind = client_obj.get("kind")?.as_str()?;
    let version = client_obj.get("version")?.as_str()?;
    let platform = client_obj.get("platform")?.as_str()?;
    if !is_client_field(kind) || !is_client_field(version) || !is_client_field(platform) {
        return None;
    }
    let device = obj.get("device").and_then(|v| {
        let dev = v.as_object()?;
        let name = normalize_device_name(dev.get("name")?.as_str()?)?;
        let model = dev.get("model")?.as_str()?;
        is_device_model(model).then(|| PairingDeviceHello {
            name,
            model: model.to_string(),
        })
    });
    let resume = obj.get("resume").and_then(|v| {
        let r = v.as_object()?;
        let token = r.get("token")?.as_str()?;
        let received = parse_safe_u64(r.get("received")?)?;
        is_resume_token(token).then(|| ResumeRequest {
            token: token.to_string(),
            received,
        })
    });
    let standby = if resume.is_some() {
        match obj.get("standby").and_then(Value::as_str) {
            Some("keep") => Some(StandbyRequest::Keep),
            Some("join") => Some(StandbyRequest::Join),
            _ => None,
        }
    } else {
        None
    };
    let features = obj
        .get("features")
        .and_then(Value::as_array)
        .and_then(|arr| {
            let kept: Vec<String> = arr
                .iter()
                .take(MAX_FEATURES)
                .filter_map(Value::as_str)
                .filter(|s| is_client_field(s))
                .map(ToString::to_string)
                .collect();
            (!kept.is_empty()).then_some(kept)
        });
    let account = obj
        .get("account")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Some(Hello {
        kind: "hello".to_string(),
        protocol: ProtocolRange {
            min: min_u64 as u32,
            max: max_u64 as u32,
        },
        client: ClientInfo {
            kind: kind.to_string(),
            version: version.to_string(),
            platform: platform.to_string(),
        },
        role,
        device,
        features,
        resume,
        standby,
        account,
    })
}

/// Validates and parses a host `welcome` message matching `parseWelcome()` in `protocol.ts`.
pub fn parse_welcome(value: &Value) -> Option<Welcome> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "welcome" {
        return None;
    }
    let proto_u64 = parse_safe_u64(obj.get("protocol")?)?;
    if proto_u64 < u64::from(MIN_PROTOCOL_VERSION) || proto_u64 > u64::from(PROTOCOL_VERSION) {
        return None;
    }
    let protocol = proto_u64 as u32;

    let host_obj = obj.get("host")?.as_object()?;
    let host_name = host_obj.get("name")?.as_str()?;
    let host_platform = host_obj.get("platform")?.as_str()?;
    let host_version = host_obj.get("version")?.as_str()?;
    if !is_host_field(host_name)
        || !is_client_field(host_platform)
        || !is_client_field(host_version)
    {
        return None;
    }
    let system_name = host_obj
        .get("systemName")
        .and_then(Value::as_str)
        .filter(|s| is_host_field(s))
        .map(ToString::to_string);
    let device_id = host_obj
        .get("deviceId")
        .and_then(Value::as_str)
        .filter(|s| is_device_id(s))
        .map(ToString::to_string);

    let dev_obj = obj.get("device")?.as_object()?;
    let dev_id = dev_obj.get("id")?.as_str()?;
    let dev_name_raw = dev_obj.get("name")?.as_str()?;
    let dev_name = normalize_device_name(dev_name_raw)?;
    if !is_device_id(dev_id) {
        return None;
    }

    let features = obj
        .get("features")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let terminal = obj.get("terminal").and_then(Value::as_bool) == Some(true);
    let addresses = obj
        .get("addresses")
        .map(parse_addresses)
        .unwrap_or_default();
    let relay = obj.get("relay").and_then(parse_host_relay);

    let account = obj
        .get("account")
        .and_then(Value::as_str)
        .filter(|s| is_account_id(s))
        .map(ToString::to_string);
    let client_id = if account.is_some() {
        obj.get("clientId")
            .and_then(Value::as_str)
            .filter(|s| is_client_id(s))
            .map(ToString::to_string)
    } else {
        None
    };

    let daemon = obj.get("daemon").and_then(parse_welcome_daemon);

    let (resume, resumed) = if protocol >= RESUME_VERSION {
        let resume = obj
            .get("resume")
            .and_then(Value::as_str)
            .filter(|s| is_resume_token(s))
            .map(ToString::to_string);
        let resumed = obj
            .get("resumed")
            .and_then(Value::as_object)
            .and_then(|r| r.get("request"))
            .and_then(parse_safe_u64)
            .map(|request| WelcomeResumed { request });
        (resume, resumed)
    } else {
        (None, None)
    };

    Some(Welcome {
        protocol,
        host: WelcomeHost {
            name: host_name.to_string(),
            platform: host_platform.to_string(),
            version: host_version.to_string(),
            system_name,
            device_id,
        },
        features,
        role: "owner".to_string(),
        device: WelcomeDevice {
            id: dev_id.to_string(),
            name: dev_name,
        },
        terminal,
        addresses,
        relay,
        resume,
        resumed,
        account,
        client_id,
        daemon,
    })
}

/// Parses `{ type: "pair-nonce", nonce }` where `nonce` is 32 base64url bytes.
pub fn parse_pair_nonce(value: &Value) -> Option<[u8; DISCOVERY_NONCE_BYTES]> {
    let obj = value.as_object()?;
    if obj.len() != 2 || obj.get("type")?.as_str()? != "pair-nonce" {
        return None;
    }
    let raw = obj.get("nonce")?.as_str()?;
    let bytes = decode_base64url(raw)?;
    bytes.try_into().ok()
}

/// Validates and parses a sanitized `PortError` matching `parseLaneError` / `isPortError`.
pub fn parse_port_error(value: &Value) -> Option<PortError> {
    let obj = value.as_object()?;
    let code = PortErrorCode::from_wire(obj.get("code")?.as_str()?)?;
    let message = obj.get("message")?.as_str()?;
    if message.len() > MAX_ERROR_MESSAGE_BYTES {
        return None;
    }
    let log = obj
        .get("log")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= MAX_ERROR_MESSAGE_BYTES)
        .map(ToString::to_string);
    let data = match obj.get("data") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let encoded = serde_json::to_vec(v).ok()?;
            (encoded.len() <= MAX_ERROR_DATA_BYTES).then(|| v.clone())
        }
    };
    Some(PortError {
        code,
        message: message.to_string(),
        log,
        data,
    })
}

/// Checks whether a SDP contains strictly one `m=application` section and no media sections.
fn only_data_section_sdp(sdp: &str) -> bool {
    if sdp.is_empty() || sdp.len() > MAX_P2P_SDP {
        return false;
    }
    let mut sections = 0usize;
    let mut has_application = false;
    for line in sdp.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("m=") {
            sections += 1;
            let lower = rest.to_ascii_lowercase();
            if lower.starts_with("application ") || lower.starts_with("application\t") {
                has_application = true;
            } else {
                return false;
            }
        }
    }
    sections == 1 && has_application
}

/// Returns true if `value` has a `type` starting with `"p2p."`.
pub fn is_p2p_message(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|o| o.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| t.starts_with("p2p."))
}

/// Parses and validates an incoming encrypted WebRTC P2P signaling message.
pub fn parse_p2p_signal(value: &Value) -> Option<P2pSignal> {
    let obj = value.as_object()?;
    let msg_type = obj.get("type")?.as_str()?;
    let id = obj.get("id")?.as_str()?;
    if !is_token_id(id) {
        return None;
    }
    match msg_type {
        "p2p.offer" => {
            let sdp = obj.get("sdp")?.as_str()?;
            only_data_section_sdp(sdp).then(|| P2pSignal::Offer {
                id: id.to_string(),
                sdp: sdp.to_string(),
            })
        }
        "p2p.answer" => {
            let sdp = obj.get("sdp")?.as_str()?;
            only_data_section_sdp(sdp).then(|| P2pSignal::Answer {
                id: id.to_string(),
                sdp: sdp.to_string(),
            })
        }
        "p2p.candidate" => {
            let candidate = obj.get("candidate")?.as_str()?;
            let mid = obj.get("mid")?.as_str()?;
            if candidate.len() > MAX_P2P_CANDIDATE || mid.is_empty() || mid.len() > 64 {
                return None;
            }
            Some(P2pSignal::Candidate {
                id: id.to_string(),
                candidate: candidate.to_string(),
                mid: mid.to_string(),
            })
        }
        "p2p.close" => {
            let reason = match obj.get("reason") {
                None => None,
                Some(v) => {
                    let s = v.as_str()?;
                    match s {
                        "symmetric_nat" | "udp_blocked" | "timeout" | "ice_failed"
                        | "rate_limited" | "unsupported" | "closed" => Some(s.to_string()),
                        _ => return None,
                    }
                }
            };
            Some(P2pSignal::Close {
                id: id.to_string(),
                reason,
            })
        }
        _ => None,
    }
}

/// Returns true if `msg_type` is one of the session-owned control types in `HostLink`'s `OWN` set.
pub fn is_session_owned_type(msg_type: &str) -> bool {
    matches!(
        msg_type,
        "addresses"
            | "relay"
            | "renamed"
            | "host.renamed"
            | "terminal"
            | "relay.regions"
            | "relay.own"
            | "direct-session-learned"
    )
}

/// Helper to build a cleaned shallow JSON map skipping prototype-pollution keys.
pub fn sanitize_json_object(obj: &Map<String, Value>) -> BTreeMap<String, Value> {
    let mut cleaned = BTreeMap::new();
    for (key, value) in obj {
        if key == "__proto__" || key == "constructor" || key == "prototype" {
            continue;
        }
        cleaned.insert(key.clone(), value.clone());
    }
    cleaned
}
