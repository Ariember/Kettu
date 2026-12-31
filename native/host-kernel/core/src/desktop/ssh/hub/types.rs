//! Public types, sanitized errors, key-safe identity, and configuration for [`super::SshHostHub`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::alphabet::STANDARD as BASE64_ALPHABET;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::Value;

use crate::desktop::ssh::channel::{
    ChannelConfig as SubprocessChannelConfig, ChannelError as SubprocessChannelError,
    ChannelTarget, ConnectMode, DaemonBootstrap, LoopbackTarget, SshAuthMode, SshDevice,
    TransportKind, UnsupportedAuthKind,
};
use crate::desktop::ssh::tunnels::{PortError as TunnelPortError, RemoteHubEvent};
use crate::desktop::ssh::vault::sanitize_diagnostic_text;
use crate::transport::channel::{
    ChannelConfig as NoiseChannelConfig, ChannelError as NoiseChannelError, KEY_LEN, StaticKeypair,
};
use crate::transport::session::{
    ClosingReason, DirectAddress, PortError, PortErrorCode, SessionConfig, SessionError, Welcome,
};
use crate::transport::transfer::sha256_hex;

pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_RECONNECT_INITIAL_DELAY: Duration = Duration::from_secs(1);
pub const DEFAULT_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(60);
pub const DEFAULT_EVENT_QUEUE_CAPACITY: usize = 256;
/// Maximum JavaScript-safe integer (`Number.MAX_SAFE_INTEGER`, `2^53 - 1`) for wire generations.
pub const MAX_SAFE_GENERATION: u64 = (1u64 << 53) - 1;

/// Allowed remote terminal RPC methods matching `ALLOWED_REMOTE_TERMINAL_METHODS` in
/// `native/desktop/preview/live-remote-hub.ts`.
pub const ALLOWED_REMOTE_TERMINAL_METHODS: &[&str] = &[
    "terminals.list",
    "terminals.create",
    "terminals.attach",
    "terminals.detach",
    "terminals.input",
    "terminals.resize",
    "terminals.ack",
    "terminals.kill",
    "terminals.restart",
];

const CANONICAL_BASE64: GeneralPurpose = GeneralPurpose::new(
    &BASE64_ALPHABET,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(false),
);

/// Local device X25519 identity for Noise IK authentication.
///
/// Intentionally does NOT implement `Debug` so static key material can never be formatted
/// or accidentally written to logs.
#[derive(Clone)]
pub struct HubIdentity {
    keypair: Arc<StaticKeypair>,
    device_id: String,
}

impl HubIdentity {
    pub fn new(keypair: StaticKeypair) -> Self {
        let device_id = derive_host_id(keypair.public_key());
        Self {
            keypair: Arc::new(keypair),
            device_id,
        }
    }

    pub fn from_private_bytes(private: [u8; KEY_LEN]) -> Result<Self, HubError> {
        let keypair = StaticKeypair::from_private(private).map_err(HubError::Noise)?;
        Ok(Self::new(keypair))
    }

    pub fn from_private_slice(slice: &[u8]) -> Result<Self, HubError> {
        let keypair = StaticKeypair::from_private_slice(slice).map_err(HubError::Noise)?;
        Ok(Self::new(keypair))
    }

    pub fn public_key(&self) -> &[u8; KEY_LEN] {
        self.keypair.public_key()
    }

    pub fn public_key_base64(&self) -> String {
        STANDARD.encode(self.keypair.public_key())
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub(super) fn keypair(&self) -> &StaticKeypair {
        &self.keypair
    }
}

/// Derives the 32-hex Oinas host/device ID from a 32-byte X25519 public key.
pub fn derive_host_id(public_key: &[u8; KEY_LEN]) -> String {
    sha256_hex(public_key)[..32].to_owned()
}

/// Strictly decodes a canonical 32-byte base64 X25519 public key (rejecting all-zero keys).
pub fn decode_canonical_x25519_key(raw: &str) -> Option<[u8; KEY_LEN]> {
    if raw.len() != 44 {
        return None;
    }
    let decoded = CANONICAL_BASE64.decode(raw.as_bytes()).ok()?;
    if decoded.len() != KEY_LEN {
        return None;
    }
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(&decoded);
    if key == [0u8; KEY_LEN] {
        return None;
    }
    Some(key)
}

/// Reconnect and timeout policy for the worker-owned connection loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub auto_reconnect: bool,
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub handshake_timeout: Duration,
    pub default_request_timeout: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            auto_reconnect: true,
            initial_delay: DEFAULT_RECONNECT_INITIAL_DELAY,
            max_delay: DEFAULT_RECONNECT_MAX_DELAY,
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            default_request_timeout: DEFAULT_REQUEST_TIMEOUT,
        }
    }
}

impl ReconnectPolicy {
    /// Exponential backoff matching `retryDelay` in `src/remote-host/client.ts` (capped at `max_delay`).
    pub fn delay_for_failure(&self, consecutive_failures: u32) -> Duration {
        let base_ms = self.initial_delay.as_millis().max(1) as u64;
        let max_ms = self.max_delay.as_millis().max(base_ms as u128) as u64;
        let shift = consecutive_failures.saturating_sub(1).min(20);
        let mult = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        Duration::from_millis(base_ms.saturating_mul(mult).min(max_ms))
    }
}

/// Configuration for one authorized SSH or WSL remote-host connection.
#[derive(Clone)]
pub struct SshHostHubConfig {
    pub target: ChannelTarget,
    pub mode: ConnectMode,
    pub identity: HubIdentity,
    /// Pinned 32-byte X25519 host static public key. Required for `ConnectMode::Direct`;
    /// optional for initial `ConnectMode::Bootstrap` where `kettu ssh-setup` supplies and
    /// verifies the daemon key over the authenticated SSH/WSL channel.
    pub expected_host_public_key: Option<[u8; KEY_LEN]>,
    pub session: SessionConfig,
    pub channel: SubprocessChannelConfig,
    pub noise: NoiseChannelConfig,
    pub reconnect: ReconnectPolicy,
}

impl SshHostHubConfig {
    pub fn bootstrap(
        target: ChannelTarget,
        identity: HubIdentity,
        session: SessionConfig,
        device: Option<SshDevice>,
        expected_host_public_key: Option<[u8; KEY_LEN]>,
    ) -> Self {
        let expected_b64 = expected_host_public_key.map(|k| STANDARD.encode(k));
        Self {
            target,
            mode: ConnectMode::Bootstrap {
                device,
                expected_public_key: expected_b64,
            },
            identity,
            expected_host_public_key,
            session,
            channel: SubprocessChannelConfig::default(),
            noise: NoiseChannelConfig::default(),
            reconnect: ReconnectPolicy::default(),
        }
    }

    pub fn direct(
        target: ChannelTarget,
        loopback: LoopbackTarget,
        identity: HubIdentity,
        expected_host_public_key: [u8; KEY_LEN],
        session: SessionConfig,
    ) -> Self {
        Self {
            target,
            mode: ConnectMode::Direct { target: loopback },
            identity,
            expected_host_public_key: Some(expected_host_public_key),
            session,
            channel: SubprocessChannelConfig::default(),
            noise: NoiseChannelConfig::default(),
            reconnect: ReconnectPolicy::default(),
        }
    }

    pub fn transport_kind(&self) -> TransportKind {
        match self.target {
            ChannelTarget::Ssh(_) => TransportKind::Ssh,
            ChannelTarget::Wsl(_) => TransportKind::Wsl,
        }
    }

    /// Pure preflight validation with zero I/O or subprocess side effects.
    pub(super) fn validate_and_normalize(&mut self) -> Result<(), HubError> {
        match &self.target {
            ChannelTarget::Ssh(ssh) => {
                if let SshAuthMode::Unsupported(kind) = ssh.auth {
                    return Err(HubError::UnsupportedCredential(kind));
                }
            }
            ChannelTarget::Wsl(wsl) => {
                if !cfg!(windows) && wsl.program.is_none() {
                    return Err(HubError::Channel(
                        SubprocessChannelError::UnsupportedPlatform,
                    ));
                }
            }
        }

        if let Some(pinned) = self.expected_host_public_key
            && pinned == [0u8; KEY_LEN]
        {
            return Err(HubError::InvalidConfig("invalid_expected_host_public_key"));
        }

        match &mut self.mode {
            ConnectMode::Direct { target } => {
                if target.port == 0 {
                    return Err(HubError::InvalidConfig("invalid_loopback_port"));
                }
                if self.expected_host_public_key.is_none() {
                    return Err(HubError::InvalidConfig(
                        "direct_connect_requires_host_public_key",
                    ));
                }
            }
            ConnectMode::Bootstrap {
                expected_public_key,
                ..
            } => {
                if let Some(raw) = expected_public_key.as_deref() {
                    let parsed = decode_canonical_x25519_key(raw)
                        .ok_or(HubError::InvalidConfig("invalid_expected_public_key"))?;
                    if let Some(pinned) = self.expected_host_public_key {
                        if pinned != parsed {
                            return Err(HubError::InvalidConfig(
                                "conflicting_expected_host_public_key",
                            ));
                        }
                    } else {
                        self.expected_host_public_key = Some(parsed);
                    }
                } else if let Some(pinned) = self.expected_host_public_key {
                    *expected_public_key = Some(STANDARD.encode(pinned));
                }
            }
        }

        if self.reconnect.handshake_timeout.is_zero() {
            return Err(HubError::InvalidConfig("invalid_handshake_timeout"));
        }
        if self.reconnect.default_request_timeout.is_zero() {
            return Err(HubError::InvalidConfig("invalid_request_timeout"));
        }
        Ok(())
    }
}

impl fmt::Debug for SshHostHubConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pinned_host_id = self.expected_host_public_key.as_ref().map(derive_host_id);
        f.debug_struct("SshHostHubConfig")
            .field("transport", &self.transport_kind())
            .field("device_id", &self.identity.device_id())
            .field("pinned_host_id", &pinned_host_id)
            .field("reconnect", &self.reconnect)
            .finish()
    }
}

/// Lifecycle state of a single [`super::SshHostHub`] connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubState {
    Idle,
    Connecting,
    Online,
    Reconnecting,
    Disconnected,
    Stopped,
    Closed,
}

/// Secret-free diagnostic error record safe for UI and broker status snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedError {
    pub code: &'static str,
    pub detail: String,
}

impl SanitizedError {
    pub fn new(code: &'static str, raw_detail: &str) -> Self {
        let detail = sanitize_diagnostic_text(raw_detail).unwrap_or_default();
        Self { code, detail }
    }
}

/// Error returned by [`super::SshHostHub`] and [`super::HubRequestChannel`].
#[derive(Clone, Debug, PartialEq)]
pub enum HubError {
    /// Credential mode requires Node host / interactive sign-in; safe to fall back to `needs_host`
    /// because zero subprocess, thread, or filesystem side effects have occurred.
    UnsupportedCredential(UnsupportedAuthKind),
    InvalidConfig(&'static str),
    Channel(SubprocessChannelError),
    Noise(NoiseChannelError),
    Session(SessionError),
    Rpc(PortError),
    HostKeyMismatch,
    UnauthenticatedHost(&'static str),
    HandshakeTimeout,
    WelcomeTimeout,
    RequestTimeout,
    Cancelled,
    StaleGeneration {
        active: u64,
        requested: u64,
    },
    NotOnline,
    OperationRestricted(&'static str),
    Closing(ClosingReason),
    Protocol(&'static str),
    Closed,
}

impl HubError {
    /// True ONLY when zero side effects occurred and delegating to `needs_host` is safe.
    pub const fn can_fallback_to_host(&self) -> bool {
        match self {
            Self::UnsupportedCredential(_) => true,
            Self::Channel(err) => err.can_fallback_to_host(),
            _ => false,
        }
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedCredential(_) => "needs_host",
            Self::InvalidConfig(_) => "invalid_request",
            Self::Channel(err) => err.code(),
            Self::Noise(err) => err.safe_code(),
            Self::Session(SessionError::StaleGeneration { .. }) => "session_closed",
            Self::Session(SessionError::InvalidParam(_)) => "invalid_request",
            Self::Session(SessionError::Unsupported(_)) => "unsupported_op",
            Self::Session(SessionError::CapacityExceeded | SessionError::PreAdoptRpcBusy) => {
                "session_busy"
            }
            Self::Session(_) => "request_failed",
            Self::Rpc(err) => match err.code {
                PortErrorCode::Forbidden | PortErrorCode::Restricted => "operation_restricted",
                PortErrorCode::Busy => "session_busy",
                PortErrorCode::InvalidParams => "invalid_request",
                PortErrorCode::NotFound => "not_found",
                PortErrorCode::Unavailable
                | PortErrorCode::AgentUnavailable
                | PortErrorCode::HostOffline => "agent_unavailable",
                PortErrorCode::UnknownMethod | PortErrorCode::Unsupported => "unsupported_op",
                PortErrorCode::Timeout => "timeout",
                _ => "request_failed",
            },
            Self::HostKeyMismatch => "other_host",
            Self::UnauthenticatedHost(_) => "auth_failed",
            Self::HandshakeTimeout | Self::WelcomeTimeout | Self::RequestTimeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::StaleGeneration { .. } | Self::Closed => "session_closed",
            Self::NotOnline => "agent_unavailable",
            Self::OperationRestricted(_) => "operation_restricted",
            Self::Closing(ClosingReason::Removed | ClosingReason::Rejected) => {
                "operation_restricted"
            }
            Self::Closing(ClosingReason::UpdateClient) => "update_client",
            Self::Closing(ClosingReason::UpdateHost) => "update_host",
            Self::Closing(ClosingReason::OtherAccount) => "other_account",
            Self::Closing(_) => "session_closed",
            Self::Protocol(_) => "request_failed",
        }
    }

    pub fn to_sanitized(&self) -> SanitizedError {
        let raw = match self {
            Self::UnsupportedCredential(_) => "Unsupported SSH credential mode",
            Self::InvalidConfig(msg) => msg,
            Self::Channel(SubprocessChannelError::TimedOut { detail, .. })
            | Self::Channel(SubprocessChannelError::ExecutableMissing { detail, .. })
            | Self::Channel(SubprocessChannelError::SpawnFailed { detail, .. })
            | Self::Channel(SubprocessChannelError::DaemonNotInstalled { detail, .. })
            | Self::Channel(SubprocessChannelError::DaemonNotRunning { detail, .. })
            | Self::Channel(SubprocessChannelError::BootstrapFailed { detail, .. }) => {
                detail.as_str()
            }
            Self::Channel(err) => err.code(),
            Self::Noise(err) => err.reason(),
            Self::Session(_) => self.code(),
            Self::Rpc(err) => err.message.as_str(),
            Self::HostKeyMismatch => "Remote host key does not match expected host",
            Self::UnauthenticatedHost(msg) => msg,
            Self::HandshakeTimeout => "Noise handshake timed out",
            Self::WelcomeTimeout => "Host welcome timed out",
            Self::RequestTimeout => "Remote request timed out",
            Self::Cancelled => "Connection cancelled",
            Self::StaleGeneration { .. } => "Connection generation superseded",
            Self::NotOnline => "Remote host is not online",
            Self::OperationRestricted(msg) => msg,
            Self::Closing(reason) => reason.as_str(),
            Self::Protocol(msg) => msg,
            Self::Closed => "Connection closed",
        };
        SanitizedError::new(self.code(), raw)
    }

    pub fn to_tunnel_port_error(&self) -> TunnelPortError {
        match self {
            Self::Rpc(err) => TunnelPortError {
                code: err.code.as_str().to_owned(),
                message: sanitize_diagnostic_text(&err.message)
                    .unwrap_or_else(|| "Remote host request failed".to_owned()),
                log: err.log.as_deref().and_then(sanitize_diagnostic_text),
                data: err.data.clone(),
            },
            Self::StaleGeneration { .. } | Self::Closed => {
                TunnelPortError::new("session_closed", "Host session closed")
            }
            Self::NotOnline => TunnelPortError::new("agent_unavailable", "Remote host is offline"),
            Self::RequestTimeout | Self::HandshakeTimeout | Self::WelcomeTimeout => {
                TunnelPortError::new("timeout", "Remote host request timed out")
            }
            Self::OperationRestricted(msg) => TunnelPortError::new("restricted", *msg),
            Self::InvalidConfig(msg) => TunnelPortError::new("invalid_params", *msg),
            _ => {
                let sanitized = self.to_sanitized();
                TunnelPortError::new(sanitized.code, sanitized.detail)
            }
        }
    }
}

impl fmt::Display for HubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sanitized = self.to_sanitized();
        if sanitized.detail.is_empty() {
            f.write_str(sanitized.code)
        } else {
            write!(f, "{}: {}", sanitized.code, sanitized.detail)
        }
    }
}

impl std::error::Error for HubError {}

impl From<SubprocessChannelError> for HubError {
    fn from(err: SubprocessChannelError) -> Self {
        match err {
            SubprocessChannelError::UnsupportedCredential(kind) => {
                Self::UnsupportedCredential(kind)
            }
            SubprocessChannelError::HostKeyMismatch => Self::HostKeyMismatch,
            SubprocessChannelError::Cancelled => Self::Cancelled,
            other => Self::Channel(other),
        }
    }
}

impl From<NoiseChannelError> for HubError {
    fn from(err: NoiseChannelError) -> Self {
        Self::Noise(err)
    }
}

impl From<SessionError> for HubError {
    fn from(err: SessionError) -> Self {
        match err {
            SessionError::StaleGeneration { expected, actual } => Self::StaleGeneration {
                active: expected,
                requested: actual,
            },
            other => Self::Session(other),
        }
    }
}

/// Result of a control-lane RPC call, including optional `$stream` downloaded payloads.
#[derive(Clone, Debug, PartialEq)]
pub enum RpcResponse {
    Json(Value),
    WithStreams {
        result: Value,
        streams: BTreeMap<u32, Vec<u8>>,
    },
}

impl RpcResponse {
    pub fn result(&self) -> &Value {
        match self {
            Self::Json(v) => v,
            Self::WithStreams { result, .. } => result,
        }
    }

    pub fn into_result(self) -> Value {
        match self {
            Self::Json(v) => v,
            Self::WithStreams { result, .. } => result,
        }
    }
}

/// Sanitized connection snapshot safe for desktop hosts handlers and UI projection.
///
/// Never exposes private keys or session resume tokens (`welcome.resume` is stripped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubSnapshot {
    pub state: HubState,
    pub generation: u64,
    pub host_id: Option<String>,
    pub device_id: String,
    pub transport: TransportKind,
    pub loopback: Option<LoopbackTarget>,
    pub welcome: Option<Welcome>,
    pub bootstrap: Option<DaemonBootstrap>,
    pub terminal_allowed: bool,
    pub supports_data_lane: bool,
    pub last_error: Option<SanitizedError>,
}

/// Sanitized lifecycle and follow/host event emitted by [`super::SshHostHub`].
#[derive(Clone, Debug, PartialEq)]
pub enum HubEvent {
    StateChanged {
        state: HubState,
        generation: u64,
        host_id: Option<String>,
        error: Option<SanitizedError>,
    },
    Connected {
        generation: u64,
        host_id: String,
        resumed: bool,
        welcome: Welcome,
    },
    Disconnected {
        generation: u64,
        host_id: Option<String>,
        reason: Option<ClosingReason>,
        resumable: bool,
    },
    Closed {
        generation: u64,
        host_id: Option<String>,
    },
    Resync {
        generation: u64,
        host_id: Option<String>,
    },
    /// Sanitized host-protocol event (follow/session/agent updates; `browser.call` and
    /// `terminal.*` are excluded).
    HostEvent {
        generation: u64,
        host_id: String,
        event: Value,
    },
    /// Terminal stream event emitted only when `welcome.terminal` is true.
    TerminalEvent {
        generation: u64,
        host_id: String,
        event: Value,
    },
    TerminalsRestarted {
        generation: u64,
        host_id: String,
        ids: Vec<String>,
    },
    TerminalAccessChanged {
        generation: u64,
        host_id: String,
        allowed: bool,
    },
    /// Unmatched non-session-owned host JSON message not consumed by `ClientForwards`.
    HostMessage {
        generation: u64,
        host_id: String,
        message: Value,
    },
    AddressesUpdated {
        generation: u64,
        host_id: String,
        addresses: Vec<DirectAddress>,
    },
    DeviceRenamed {
        generation: u64,
        host_id: String,
        name: String,
    },
    HostRenamed {
        generation: u64,
        host_id: String,
        name: String,
    },
    Pong {
        generation: u64,
        host_id: String,
        rtt_ms: u64,
    },
    Closing {
        generation: u64,
        host_id: String,
        reason: ClosingReason,
    },
}

impl HubEvent {
    /// Projects lifecycle events onto [`RemoteHubEvent`] for [`crate::desktop::ssh::tunnels::LiveRemoteTunnelsService`].
    pub fn to_tunnels_event(&self) -> Option<RemoteHubEvent> {
        match self {
            Self::Closed {
                host_id: Some(host_id),
                ..
            }
            | Self::Disconnected {
                host_id: Some(host_id),
                resumable: false,
                ..
            } => Some(RemoteHubEvent::Closed {
                host_id: host_id.clone(),
            }),
            Self::Resync {
                host_id: Some(host_id),
                ..
            } => Some(RemoteHubEvent::Resync {
                host_id: host_id.clone(),
            }),
            Self::Connected { .. } | Self::StateChanged { .. } => Some(RemoteHubEvent::Changed),
            _ => None,
        }
    }
}

/// Strips bearer `resume` token from [`Welcome`] before exposing it to external listeners/snapshots.
pub(super) fn sanitize_welcome(mut welcome: Welcome) -> Welcome {
    welcome.resume = None;
    welcome
}
