//! Generation-scoped remote host session wire engine mirroring `HostSession`
//! and `HostLink` control-plane semantics in `src/remote-host/client.ts`.
//!
//! Operates strictly on decrypted channel messages (`ChannelFrame::Json` and
//! `ChannelFrame::Bytes`) with deterministic caller-supplied timestamps. All
//! network I/O, Noise cryptography, and credential storage remain outside this
//! module.

use std::collections::{BTreeMap, VecDeque};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::data_lane::{
    DATA_LANE_IDLE_MS, DataLaneCoordinator, DataLaneEvent, DataLaneRelayPolicy, DataLaneSession,
};
use super::keepalive::{Acknowledger, KeepaliveAction, KeepaliveState, KeepaliveTimings};
use super::protocol::{
    ClientInfo, ClosingReason, DATA_LANE_FEATURE, DISCOVERY_NONCE_BYTES, DirectAddress, Hello,
    HostRelay, KEEPALIVE_VERSION, MAX_PACE_MS, MAX_RETRY_MS, P2P_DATA_FEATURE, P2P_FEATURE,
    P2pSignal, PROMOTE_TIMEOUT_MS, PairGroup, PortError, PortErrorCode, REGIONS_CHANNEL_FEATURE,
    RESUME_MS, RESUME_VERSION, RelayOwnMessage, RelayPreferMessage, RelayRegionsMessage,
    ResumeRequest, STANDBY_FEATURE, StandbyRequest, TURNED_AWAY_MS, WELCOME_TIMEOUT_MS, Welcome,
    ack_json, decode_base64url, desktop_hello_features, is_p2p_message, is_session_owned_type,
    normalize_device_name, pace_json, pair_commit_json, pair_confirm_json, pair_reveal_json,
    parse_addresses, parse_closing, parse_host_renamed, parse_p2p_signal, parse_pair_nonce,
    parse_port_error, parse_relay_moved, parse_relay_own, parse_relay_regions, parse_renamed,
    parse_safe_u64, parse_terminal_access, parse_terminals_restarted, parse_welcome, ping_json,
    pong_json, rename_json, standby_promote_json,
};
use super::requests::{
    DEFAULT_MAX_IN_FLIGHT, RequestEvent, RequestInboundOutcome, RequestSubmitError, RequestTable,
};
use super::{ChannelFrame, OutboundFrame};

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub client: ClientInfo,
    pub device_name: String,
    pub browser_feature: bool,
    pub regions_channel: bool,
    /// Optional Kettu account ID (never an access/relay token).
    pub account_id: Option<String>,
    /// Canonical origin of the main Kettu relay, used to validate `relay.own`.
    pub main_relay_origin: Option<String>,
    pub direct_keepalive: KeepaliveTimings,
    pub relay_keepalive: KeepaliveTimings,
    pub welcome_timeout_ms: u64,
    pub promote_timeout_ms: u64,
    pub resume_window_ms: u64,
    pub data_lane_idle_ms: u64,
    pub max_in_flight: usize,
}

impl SessionConfig {
    pub fn desktop(
        version: impl Into<String>,
        platform: impl Into<String>,
        device_name: impl Into<String>,
    ) -> Self {
        Self {
            client: ClientInfo {
                kind: "desktop".to_string(),
                version: version.into(),
                platform: platform.into(),
            },
            device_name: device_name.into(),
            browser_feature: true,
            regions_channel: true,
            account_id: None,
            main_relay_origin: None,
            direct_keepalive: KeepaliveTimings::DEVICE_DIRECT,
            relay_keepalive: KeepaliveTimings::DEVICE_RELAY,
            welcome_timeout_ms: WELCOME_TIMEOUT_MS,
            promote_timeout_ms: PROMOTE_TIMEOUT_MS,
            resume_window_ms: RESUME_MS,
            data_lane_idle_ms: DATA_LANE_IDLE_MS,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryStep {
    AwaitNonce,
    AwaitReveal,
    AwaitConfirm,
    Confirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Idle,
    Pairing {
        discovery: Option<DiscoveryStep>,
    },
    Connecting {
        asked_resume: bool,
        taken_over: bool,
    },
    Online,
    Detached {
        dropped_at_ms: u64,
        resume_expires_at_ms: u64,
    },
    Disconnected,
    Stopped {
        reason: ClosingReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectPlan {
    /// Resumable session kept alive until `resume_expires_at_ms`; reconnect with resume hello.
    ResumeWithin {
        generation: u64,
        resume_expires_at_ms: u64,
    },
    /// Session ended cleanly or cannot be resumed; start a fresh handshake/hello.
    FreshReconnect { reason: Option<ClosingReason> },
    /// Policy-delayed retry (`update_host` -> 60s, `other_account` -> 10m).
    RetryAfter {
        reason: ClosingReason,
        delay_ms: u64,
    },
    /// Do not reconnect automatically (`removed`, `update_client`, `rejected`).
    Stopped { reason: ClosingReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    StaleGeneration { expected: u64, actual: u64 },
    InvalidState(&'static str),
    InvalidParam(&'static str),
    Unsupported(&'static str),
    DuplicateRequestId(i64),
    CapacityExceeded,
    PreAdoptRpcBusy,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// Pairing or control session was welcomed by the host.
    Welcomed {
        generation: u64,
        welcome: Welcome,
        resumed: bool,
    },
    /// Host sent its 32-byte nonce during same-account discovery pairing.
    DiscoveryNonce {
        generation: u64,
        host_nonce: [u8; DISCOVERY_NONCE_BYTES],
    },
    /// Standard RPC response mapped back to caller's request ID.
    Response {
        generation: u64,
        id: i64,
        result: Value,
    },
    /// RPC response whose result contained `$stream` downloads, delivered once assembled.
    ResponseWithStreams {
        generation: u64,
        id: i64,
        result: Value,
        streams: BTreeMap<u32, Vec<u8>>,
    },
    /// RPC error (host-originated, timeout, stream failure, or session loss).
    RpcError {
        generation: u64,
        id: i64,
        error: PortError,
    },
    /// Response to an internal `id = 0` pre-adopt management RPC.
    PreAdoptResponse { generation: u64, result: Value },
    /// Error from an internal `id = 0` pre-adopt management RPC.
    PreAdoptError { generation: u64, error: PortError },
    /// Host-protocol `{ type: "event", event: ... }` notification for the broker/UI.
    HostEvent { generation: u64, event: Value },
    /// Other non-session-owned host-protocol JSON (such as `forward.open`).
    HostMessage { generation: u64, message: Value },
    /// Stream bytes not claimed by any active RPC download (e.g. browser forward stream).
    UnmatchedBytes {
        generation: u64,
        stream: u32,
        data: Vec<u8>,
    },
    /// Unmatched `stream.end` or `stream.cancel` not claimed by any active RPC download.
    UnmatchedStreamControl { generation: u64, message: Value },
    /// Host updated its direct addresses list.
    AddressesUpdated {
        generation: u64,
        addresses: Vec<DirectAddress>,
    },
    /// Host confirmed or changed this device's name.
    DeviceRenamed { generation: u64, name: String },
    /// Host changed its own display name.
    HostRenamed { generation: u64, name: String },
    /// Host moved to another relay, or `None` when it stopped using relays.
    RelayMoved {
        generation: u64,
        relay: Option<HostRelay>,
    },
    /// Host forwarded its signed relay region list and leg RTTs.
    RelayRegions {
        generation: u64,
        message: RelayRegionsMessage,
    },
    /// Host reported its enabled self-hosted relays, cloud groups, and routing policy.
    RelayOwn {
        generation: u64,
        message: RelayOwnMessage,
    },
    /// Host toggled terminal access for paired devices.
    TerminalAccessChanged { generation: u64, allowed: bool },
    /// Host terminal daemon restarted; listed terminal IDs stopped streaming.
    TerminalsRestarted { generation: u64, ids: Vec<String> },
    /// Host dropped patches or local session was lost; caller should resync snapshots.
    Resync { generation: u64 },
    /// Host accepted this connection as the session's standby.
    StandbyReady { generation: u64 },
    /// Encrypted WebRTC P2P signaling frame from the host.
    P2pSignal { generation: u64, signal: P2pSignal },
    /// Keepalive `pong` received with measured round-trip time.
    Pong { generation: u64, rtt_ms: u64 },
    /// Relay request keepalive suggests a non-destructive background path compare.
    EarlyPathCompare { generation: u64 },
    /// Keepalive detected peer silence; broker should close transport and reconnect.
    KeepaliveTimeout { generation: u64 },
    /// Host sent `{ type: "closing", reason }`.
    Closing {
        generation: u64,
        reason: ClosingReason,
    },
    /// Protocol violation (e.g., malformed welcome or premature discovery welcome).
    ProtocolError {
        generation: u64,
        detail: &'static str,
    },
    /// Instruction for the I/O layer to close the underlying transport for `generation`.
    CloseTransport { generation: u64 },
    /// Transport ended; indicates whether the session remains resumable.
    Disconnected {
        generation: u64,
        reason: Option<ClosingReason>,
        resumable: bool,
        resume_expires_at_ms: Option<u64>,
    },
    /// Previously resumable session expired or was lost on the host.
    SessionLost { generation: u64 },
    /// Lifecycle or stream event emitted by a coordinated Data Lane.
    DataLane(DataLaneEvent),
}

#[derive(Debug, Clone, Copy)]
struct PreAdoptRpc {
    deadline_ms: u64,
}

/// Pure-Rust, generation-scoped remote host session wire engine.
#[derive(Debug)]
pub struct HostSessionEngine {
    config: SessionConfig,
    generation: u64,
    ever_started: bool,
    phase: SessionPhase,
    via_relay: bool,
    welcome_deadline_ms: Option<u64>,
    welcome: Option<Welcome>,
    closing_reason: Option<ClosingReason>,
    resume_token: Option<String>,
    resumable: bool,
    standby_supported: bool,
    keepalive: Option<KeepaliveState>,
    acks: Acknowledger,
    requests: RequestTable,
    pre_adopt_rpc: Option<PreAdoptRpc>,
    sent_pace_ms: u64,
    data_lanes: DataLaneCoordinator,
    outbound: VecDeque<OutboundFrame>,
    events: VecDeque<SessionEvent>,
}

impl HostSessionEngine {
    pub fn new(config: SessionConfig) -> Self {
        let max_in_flight = config.max_in_flight;
        Self {
            config,
            generation: 1,
            ever_started: false,
            phase: SessionPhase::Idle,
            via_relay: false,
            welcome_deadline_ms: None,
            welcome: None,
            closing_reason: None,
            resume_token: None,
            resumable: false,
            standby_supported: false,
            keepalive: None,
            acks: Acknowledger::new(),
            requests: RequestTable::new(max_in_flight),
            pre_adopt_rpc: None,
            sent_pace_ms: 0,
            data_lanes: DataLaneCoordinator::new(),
            outbound: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase
    }

    pub fn welcome(&self) -> Option<&Welcome> {
        self.welcome.as_ref()
    }

    pub fn resume_token(&self) -> Option<&str> {
        self.resume_token.as_deref()
    }

    pub fn received_count(&self) -> u64 {
        self.acks.received()
    }

    pub fn pending_request_count(&self) -> usize {
        self.requests.pending_count()
    }

    pub fn external_pending_request_count(&self) -> usize {
        self.requests.external_pending_count()
    }

    pub fn is_online(&self) -> bool {
        self.phase == SessionPhase::Online && self.welcome.is_some()
    }

    pub fn ping_pending(&self) -> bool {
        self.keepalive
            .as_ref()
            .is_some_and(KeepaliveState::ping_pending)
    }

    pub fn supports_data_lane(&self) -> bool {
        self.welcome
            .as_ref()
            .is_some_and(|w| w.has_feature(DATA_LANE_FEATURE))
    }

    pub fn supports_p2p(&self) -> bool {
        self.welcome
            .as_ref()
            .is_some_and(|w| w.has_feature(P2P_DATA_FEATURE) || w.has_feature(P2P_FEATURE))
    }

    pub fn supports_standby(&self) -> bool {
        self.standby_supported
    }

    /// Updates account ID used in future `hello` frames (never an auth token).
    pub fn set_account_id(&mut self, account_id: Option<String>) {
        self.config.account_id = account_id;
    }

    pub fn drain_outbound(&mut self) -> Vec<OutboundFrame> {
        self.outbound.drain(..).collect()
    }

    pub fn drain_events(&mut self) -> Vec<SessionEvent> {
        self.events.drain(..).collect()
    }

    /// Builds a control-lane `Hello` reflecting current config and optional resume/standby fields.
    pub fn build_hello(
        &self,
        resume: Option<ResumeRequest>,
        standby: Option<StandbyRequest>,
    ) -> Hello {
        let features =
            desktop_hello_features(self.config.browser_feature, self.config.regions_channel);
        Hello::control(
            self.config.client.clone(),
            features,
            self.config.account_id.clone(),
            resume,
            standby,
        )
    }

    /// Builds a pairing `Hello` containing normalized `device: { name, model }`.
    pub fn build_pairing_hello(&self, model: &str) -> Hello {
        let features =
            desktop_hello_features(self.config.browser_feature, self.config.regions_channel);
        Hello::pairing(
            self.config.client.clone(),
            features,
            self.config.account_id.clone(),
            &self.config.device_name,
            model,
        )
    }

    /// Builds a `{ ...hello, role: "data" }` frame for an independent Data Lane connection.
    pub fn build_data_lane_hello(&self) -> Hello {
        let features =
            desktop_hello_features(self.config.browser_feature, self.config.regions_channel);
        Hello::data_lane(
            self.config.client.clone(),
            features,
            self.config.account_id.clone(),
        )
    }

    /// Builds a standby-join `hello` (`standby: "join"`) for an open resumable session.
    pub fn build_standby_join_hello(&self) -> Result<Value, SessionError> {
        if !self.is_online() || !self.standby_supported {
            return Err(SessionError::Unsupported(
                "Host does not support standby connections",
            ));
        }
        let Some(token) = self.resume_token.as_ref() else {
            return Err(SessionError::InvalidState(
                "No resume token available for standby join",
            ));
        };
        let hello = self.build_hello(
            Some(ResumeRequest {
                token: token.clone(),
                received: self.acks.received(),
            }),
            Some(StandbyRequest::Join),
        );
        Ok(hello.to_json())
    }

    /// Starts a control-lane connection (fresh or resuming an unexpired detached session).
    /// Queues the `hello` JSON frame and returns the active session generation.
    pub fn begin_connect(&mut self, via_relay: bool, now_ms: u64) -> Result<u64, SessionError> {
        // Expire any stale detached session before building hello so we never send an expired token.
        if let SessionPhase::Detached {
            resume_expires_at_ms,
            ..
        } = self.phase
            && now_ms >= resume_expires_at_ms
        {
            self.lose_session(PortError::unavailable("The host session expired"));
        }

        let can_resume = matches!(self.phase, SessionPhase::Detached { .. })
            && self.resumable
            && self.resume_token.is_some();

        let resume = if can_resume {
            Some(ResumeRequest {
                token: self.resume_token.clone().unwrap(),
                received: self.acks.received(),
            })
        } else {
            if self.ever_started {
                self.lose_session(PortError::unavailable("Starting new connection"));
            } else {
                self.reset_session_state();
            }
            None
        };

        self.ever_started = true;
        self.via_relay = via_relay;
        self.closing_reason = None;
        self.keepalive = None;
        self.pre_adopt_rpc = None;
        self.welcome = None;
        self.welcome_deadline_ms = Some(now_ms.saturating_add(self.config.welcome_timeout_ms));
        self.phase = SessionPhase::Connecting {
            asked_resume: resume.is_some(),
            taken_over: false,
        };

        let hello = self.build_hello(resume, None);
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(hello.to_json())));
        Ok(self.generation)
    }

    /// Starts a link/QR code pairing session (sends pairing `hello`, no fixed welcome timeout).
    pub fn begin_pairing(
        &mut self,
        model: &str,
        via_relay: bool,
        now_ms: u64,
    ) -> Result<u64, SessionError> {
        let _ = now_ms;
        if self.ever_started {
            self.lose_session(PortError::unavailable("Starting new pairing session"));
        }
        self.ever_started = true;
        self.via_relay = via_relay;
        self.closing_reason = None;
        self.welcome = None;
        self.welcome_deadline_ms = None;
        self.keepalive = None;
        self.pre_adopt_rpc = None;
        self.phase = SessionPhase::Pairing { discovery: None };

        let hello = self.build_pairing_hello(model);
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(hello.to_json())));
        Ok(self.generation)
    }

    /// Starts same-account discovery pairing by sending `pair-commit`.
    pub fn begin_discovery_pairing(
        &mut self,
        commit_b64url: &str,
        group: Option<PairGroup>,
        via_relay: bool,
    ) -> Result<u64, SessionError> {
        if decode_base64url(commit_b64url).is_none_or(|b| b.len() != DISCOVERY_NONCE_BYTES) {
            return Err(SessionError::InvalidParam(
                "Discovery commit must be a 32-byte base64url digest",
            ));
        }
        if self.ever_started {
            self.lose_session(PortError::unavailable("Starting new discovery pairing"));
        }
        self.ever_started = true;
        self.via_relay = via_relay;
        self.closing_reason = None;
        self.welcome = None;
        self.welcome_deadline_ms = None;
        self.keepalive = None;
        self.pre_adopt_rpc = None;
        self.phase = SessionPhase::Pairing {
            discovery: Some(DiscoveryStep::AwaitNonce),
        };
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(pair_commit_json(
                commit_b64url,
                group.as_ref(),
            ))));
        Ok(self.generation)
    }

    /// Reveals the device's 32-byte discovery nonce (`pair-reveal`) and sends pairing `hello`.
    pub fn reveal_discovery(
        &mut self,
        generation: u64,
        device_nonce: &[u8; DISCOVERY_NONCE_BYTES],
        model: &str,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if self.phase
            != (SessionPhase::Pairing {
                discovery: Some(DiscoveryStep::AwaitReveal),
            })
        {
            return Err(SessionError::InvalidState(
                "Discovery pairing is not awaiting reveal",
            ));
        }
        let nonce_b64 = URL_SAFE_NO_PAD.encode(device_nonce);
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(pair_reveal_json(
                &nonce_b64,
            ))));
        let hello = self.build_pairing_hello(model);
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(hello.to_json())));
        self.phase = SessionPhase::Pairing {
            discovery: Some(DiscoveryStep::AwaitConfirm),
        };
        Ok(())
    }

    /// Confirms matching 6-digit code (`pair-confirm`) so a subsequent `welcome` is accepted.
    pub fn confirm_discovery(&mut self, generation: u64) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if self.phase
            != (SessionPhase::Pairing {
                discovery: Some(DiscoveryStep::AwaitConfirm),
            })
        {
            return Err(SessionError::InvalidState(
                "Discovery pairing is not awaiting user confirmation",
            ));
        }
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(
                pair_confirm_json(),
            )));
        self.phase = SessionPhase::Pairing {
            discovery: Some(DiscoveryStep::Confirmed),
        };
        Ok(())
    }

    /// Moves an active resumable session to a new transport, optionally keeping the old one as standby.
    pub fn begin_standby_move(
        &mut self,
        generation: u64,
        via_relay: bool,
        keep_old_as_standby: bool,
        now_ms: u64,
    ) -> Result<u64, SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() || !self.resumable {
            return Err(SessionError::InvalidState(
                "Only an online resumable session can move",
            ));
        }
        let Some(token) = self.resume_token.clone() else {
            return Err(SessionError::InvalidState("Missing resume token for move"));
        };
        self.acks.pause();
        self.requests.detach();
        self.keepalive = None;
        self.via_relay = via_relay;
        self.closing_reason = None;
        self.welcome = None;
        self.welcome_deadline_ms = Some(now_ms.saturating_add(self.config.welcome_timeout_ms));
        self.phase = SessionPhase::Connecting {
            asked_resume: true,
            taken_over: false,
        };
        let standby = (keep_old_as_standby && self.standby_supported && !via_relay)
            .then_some(StandbyRequest::Keep);
        let hello = self.build_hello(
            Some(ResumeRequest {
                token,
                received: self.acks.received(),
            }),
            standby,
        );
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(hello.to_json())));
        Ok(self.generation)
    }

    /// Promotes a standby connection to take over the session (`standby.promote`).
    pub fn begin_standby_promote(
        &mut self,
        generation: u64,
        via_relay: bool,
        now_ms: u64,
    ) -> Result<u64, SessionError> {
        self.check_generation(generation)?;
        if !matches!(
            self.phase,
            SessionPhase::Online | SessionPhase::Detached { .. }
        ) || !self.resumable
            || self.resume_token.is_none()
        {
            return Err(SessionError::InvalidState(
                "Session is not eligible for standby promotion",
            ));
        }
        self.acks.pause();
        self.requests.detach();
        self.keepalive = None;
        self.via_relay = via_relay;
        self.closing_reason = None;
        self.welcome = None;
        self.welcome_deadline_ms = Some(now_ms.saturating_add(self.config.promote_timeout_ms));
        self.phase = SessionPhase::Connecting {
            asked_resume: true,
            taken_over: true,
        };
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(
                standby_promote_json(self.acks.received()),
            )));
        Ok(self.generation)
    }

    /// Queues a host-protocol RPC request under `caller_id`, assigning a monotonic wire ID
    /// when online or holding it for replay when detached within a resume window.
    pub fn send_request(
        &mut self,
        generation: u64,
        caller_id: i64,
        method: impl Into<String>,
        params: Value,
        timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<Option<u64>, SessionError> {
        self.send_request_with_upload(
            generation,
            caller_id,
            method.into(),
            params,
            None,
            timeout_ms,
            now_ms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_request_with_upload(
        &mut self,
        generation: u64,
        caller_id: i64,
        method: String,
        mut params: Value,
        upload: Option<(u32, Vec<u8>)>,
        timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<Option<u64>, SessionError> {
        self.check_generation(generation)?;
        if let Some((stream, data)) = &upload {
            if !self.is_online()
                || !self
                    .welcome()
                    .is_some_and(|w| w.has_feature(super::BYTES_FEATURE))
            {
                return Err(SessionError::InvalidState("Binary uploads are unavailable"));
            }
            if stream % 2 != 1
                || data.len() > 20 * 1024 * 1024
                || !matches!(method.as_str(), "files.upload" | "attachments.add")
                || !params["source"].as_object().is_some_and(|o| {
                    if method == "files.upload" {
                        o.is_empty()
                    } else {
                        o.len() == 2
                            && o.get("name").is_some_and(Value::is_string)
                            && o.get("mimeType").is_some_and(Value::is_string)
                    }
                })
            {
                return Err(SessionError::InvalidParam("Invalid binary upload"));
            }
            params["source"]["bytes"] = json!({ "$stream": stream });
        }
        if !matches!(
            self.phase,
            SessionPhase::Online | SessionPhase::Detached { .. }
        ) {
            return Err(SessionError::InvalidState(
                "Session is neither online nor resumable",
            ));
        }
        if let SessionPhase::Detached {
            resume_expires_at_ms,
            ..
        } = self.phase
            && now_ms >= resume_expires_at_ms
        {
            self.lose_session(PortError::unavailable("The host session expired"));
            return Err(SessionError::InvalidState("Resume window has expired"));
        }
        let (wire_id, outbound_json) = self
            .requests
            .submit(caller_id, method, params, timeout_ms, now_ms)
            .map_err(|err| match err {
                RequestSubmitError::InvalidId => {
                    SessionError::InvalidParam("Request id must be non-zero")
                }
                RequestSubmitError::InvalidMethod => {
                    SessionError::InvalidParam("Request method must be 1..=128 bytes")
                }
                RequestSubmitError::DuplicateId => SessionError::DuplicateRequestId(caller_id),
                RequestSubmitError::CapacityExceeded => SessionError::CapacityExceeded,
            })?;
        if let Some(frame) = outbound_json {
            // Enqueue the stream and its referencing RPC only after request admission.
            if let Some((stream, data)) = upload {
                self.outbound
                    .push_back(OutboundFrame::normal(ChannelFrame::Json(
                        super::protocol::stream_open_json(stream, data.len() as u64),
                    )));
                for chunk in data.chunks(super::BYTES_PER_FRAME) {
                    self.outbound
                        .push_back(OutboundFrame::normal(ChannelFrame::Bytes {
                            stream,
                            data: chunk.to_vec(),
                        }));
                }
                self.outbound
                    .push_back(OutboundFrame::normal(ChannelFrame::Json(
                        super::protocol::stream_end_json(stream),
                    )));
            }
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(frame)));
        }
        self.sync_keepalive_waiting(now_ms);
        Ok(wire_id)
    }

    /// Sends one serial pre-adopt management RPC (`id = 0`, matching `callBeforeAdopt`).
    pub fn send_pre_adopt_rpc(
        &mut self,
        generation: u64,
        method: &str,
        params: Value,
        timeout_ms: u64,
        now_ms: u64,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() {
            return Err(SessionError::InvalidState("Session is not online"));
        }
        if self.pre_adopt_rpc.is_some() {
            return Err(SessionError::PreAdoptRpcBusy);
        }
        if method.is_empty() || method.len() > 128 {
            return Err(SessionError::InvalidParam("Invalid RPC method"));
        }
        self.pre_adopt_rpc = Some(PreAdoptRpc {
            deadline_ms: now_ms.saturating_add(timeout_ms),
        });
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(json!({
                "type": "request",
                "id": 0,
                "method": method,
                "params": params,
            }))));
        Ok(())
    }

    /// Cancels a pending RPC request by `caller_id`, sending `stream.cancel` for active downloads.
    pub fn cancel_request(
        &mut self,
        generation: u64,
        caller_id: i64,
        now_ms: u64,
    ) -> Result<bool, SessionError> {
        self.check_generation(generation)?;
        let (cancelled, stream_cancels) = self.requests.cancel(caller_id);
        for frame in stream_cancels {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(frame)));
        }
        self.sync_keepalive_waiting(now_ms);
        Ok(cancelled)
    }

    /// Sends a one-way `{ type: "notify", method, params }` message on an online session.
    pub fn send_notify(
        &mut self,
        generation: u64,
        method: &str,
        params: Value,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() {
            return Err(SessionError::InvalidState("Session is not online"));
        }
        if method.is_empty() || method.len() > 128 {
            return Err(SessionError::InvalidParam("Invalid notify method"));
        }
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(json!({
                "type": "notify",
                "method": method,
                "params": params,
            }))));
        Ok(())
    }

    /// Sends `{ type: "rename", name }` once welcomed.
    pub fn send_rename(&mut self, generation: u64, name: &str) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() {
            return Err(SessionError::InvalidState("Session is not online"));
        }
        let cleaned = normalize_device_name(name)
            .ok_or(SessionError::InvalidParam("Invalid device rename"))?;
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(rename_json(
                &cleaned,
            ))));
        Ok(())
    }

    /// Sends `{ type: "pace", ms }` when connected on a resumable session and pace changed.
    pub fn send_pace(&mut self, generation: u64, ms: u64) -> Result<bool, SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() || !self.resumable {
            return Ok(false);
        }
        let clamped = ms.min(MAX_PACE_MS);
        if clamped == self.sent_pace_ms {
            return Ok(false);
        }
        self.sent_pace_ms = clamped;
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(pace_json(
                clamped,
            ))));
        Ok(true)
    }

    /// Sends `{ type: "relay.prefer", regions, list }` if the host advertised `relay-regions`.
    pub fn send_relay_prefer(
        &mut self,
        generation: u64,
        prefer: &RelayPreferMessage,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() {
            return Err(SessionError::InvalidState("Session is not online"));
        }
        if !self
            .welcome
            .as_ref()
            .is_some_and(|w| w.has_feature(REGIONS_CHANNEL_FEATURE))
        {
            return Err(SessionError::Unsupported(
                "Host does not support relay-regions",
            ));
        }
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(prefer.to_json())));
        Ok(())
    }

    /// Sends an encrypted WebRTC P2P signaling message over the active Control Lane.
    pub fn send_p2p_signal(
        &mut self,
        generation: u64,
        signal: &P2pSignal,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() {
            return Err(SessionError::InvalidState("Session is not online"));
        }
        if !self.supports_p2p() {
            return Err(SessionError::Unsupported("Host does not support P2P"));
        }
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(signal.to_json())));
        Ok(())
    }

    /// Triggers an immediate keepalive ping (e.g. after network wake) if keepalive is active.
    pub fn ping_now(&mut self, generation: u64, now_ms: u64) -> Result<bool, SessionError> {
        self.check_generation(generation)?;
        let Some(ka) = self.keepalive.as_mut() else {
            return Ok(false);
        };
        if ka.ping_now(now_ms) {
            self.outbound
                .push_back(OutboundFrame::high(ChannelFrame::Json(ping_json())));
            return Ok(true);
        }
        Ok(false)
    }

    /// Immediately flushes any pending `ack` count if connected and resumable.
    pub fn flush_ack(&mut self, generation: u64) -> Result<bool, SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() || !self.resumable {
            return Ok(false);
        }
        if let Some(received) = self.acks.flush() {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(ack_json(
                    received,
                ))));
            return Ok(true);
        }
        Ok(false)
    }

    // -----------------------------------------------------------------------
    // Data Lane coordination bound to the control session generation
    // -----------------------------------------------------------------------

    /// Opens a generation-scoped Data Lane wire session if the host advertised `data-lane`.
    /// Returns `(lane_id, hello_json)` (the `hello` is also queued inside the new lane).
    pub fn open_data_lane(
        &mut self,
        generation: u64,
        policy: DataLaneRelayPolicy,
        via_relay: bool,
        now_ms: u64,
    ) -> Result<(u64, Value), SessionError> {
        self.check_generation(generation)?;
        if !self.is_online() {
            return Err(SessionError::InvalidState("Control session is not online"));
        }
        if !self.supports_data_lane() {
            return Err(SessionError::Unsupported(
                "Host does not support data lanes",
            ));
        }
        let hello = self.build_data_lane_hello().to_json();
        let timings = if via_relay {
            self.config.relay_keepalive
        } else {
            self.config.direct_keepalive
        };
        let lane_id = self.data_lanes.open_lane(
            self.generation,
            policy,
            timings,
            self.config.data_lane_idle_ms,
            hello.clone(),
            now_ms,
        );
        Ok((lane_id, hello))
    }

    pub fn data_lane(&self, lane_id: u64) -> Option<&DataLaneSession> {
        self.data_lanes.get(lane_id)
    }

    pub fn data_lane_mut(&mut self, lane_id: u64) -> Option<&mut DataLaneSession> {
        self.data_lanes.get_mut(lane_id)
    }

    pub fn active_data_lane_count(&self) -> usize {
        self.data_lanes.active_count()
    }

    pub fn active_data_stream_count(&self) -> usize {
        self.data_lanes.active_stream_count()
    }

    pub fn mark_data_lane_draining(&mut self, lane_id: u64, close_if_idle: bool) {
        if let Some(lane) = self.data_lanes.get_mut(lane_id) {
            lane.mark_draining(close_if_idle);
            for ev in lane.drain_events() {
                self.events.push_back(SessionEvent::DataLane(ev));
            }
        }
        self.data_lanes.remove_closed();
    }

    pub fn close_data_lane(&mut self, lane_id: u64) {
        if let Some(lane) = self.data_lanes.get_mut(lane_id) {
            lane.close();
            for ev in lane.drain_events() {
                self.events.push_back(SessionEvent::DataLane(ev));
            }
        }
        self.data_lanes.remove_closed();
    }

    /// Feeds one decrypted frame into a generation-scoped Data Lane and collects its events.
    pub fn on_data_lane_frame(
        &mut self,
        generation: u64,
        lane_id: u64,
        frame: ChannelFrame,
        now_ms: u64,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        let lane = self
            .data_lanes
            .get_mut(lane_id)
            .ok_or(SessionError::InvalidParam("Unknown data lane id"))?;
        if lane.generation() != generation {
            return Err(SessionError::StaleGeneration {
                expected: lane.generation(),
                actual: generation,
            });
        }
        lane.on_frame(frame, now_ms);
        for ev in lane.drain_events() {
            self.events.push_back(SessionEvent::DataLane(ev));
        }
        self.data_lanes.remove_closed();
        Ok(())
    }

    /// Drains queued outbound frames for a coordinated Data Lane.
    pub fn drain_data_lane_outbound(&mut self, lane_id: u64) -> Vec<OutboundFrame> {
        self.data_lanes
            .get_mut(lane_id)
            .map_or_else(Vec::new, DataLaneSession::drain_outbound)
    }

    // -----------------------------------------------------------------------
    // Inbound frame processing
    // -----------------------------------------------------------------------

    /// Processes one decrypted channel frame belonging to `generation`.
    pub fn on_frame(
        &mut self,
        generation: u64,
        frame: ChannelFrame,
        now_ms: u64,
    ) -> Result<(), SessionError> {
        self.check_generation(generation)?;
        if matches!(
            self.phase,
            SessionPhase::Idle
                | SessionPhase::Detached { .. }
                | SessionPhase::Disconnected
                | SessionPhase::Stopped { .. }
        ) {
            return Err(SessionError::InvalidState(
                "No active transport for incoming frame",
            ));
        }

        // 1. Keepalive ping/pong (connection-scoped, never counted in acks).
        if let Some(ka) = self.keepalive.as_mut() {
            let rtt = ka.heard(now_ms);
            if let ChannelFrame::Json(ref val) = frame
                && let Some(msg_type) = val.get("type").and_then(Value::as_str)
            {
                if msg_type == "ping" {
                    self.outbound
                        .push_back(OutboundFrame::high(ChannelFrame::Json(pong_json())));
                    return Ok(());
                }
                if msg_type == "pong" {
                    if let Some(rtt_ms) = rtt {
                        self.events.push_back(SessionEvent::Pong {
                            generation: self.generation,
                            rtt_ms,
                        });
                    }
                    return Ok(());
                }
            }
        }

        // 2. Host `closing` notice (not counted in acks).
        if let ChannelFrame::Json(ref val) = frame
            && val.get("type").and_then(Value::as_str) == Some("closing")
        {
            if let Some(reason) = parse_closing(val) {
                self.closing_reason = Some(reason);
                self.events.push_back(SessionEvent::Closing {
                    generation: self.generation,
                    reason,
                });
            }
            return Ok(());
        }

        // 3. Pre-welcome states: discovery nonce exchange or welcome validation.
        if self.welcome.is_none() {
            self.handle_pre_welcome(frame, now_ms);
            return Ok(());
        }

        // 4. Post-welcome: count message for v2+ acks.
        if self.resumable {
            let byte_len = match &frame {
                ChannelFrame::Json(_) => 0,
                ChannelFrame::Bytes { data, .. } => data.len(),
            };
            if let Some(received) = self.acks.counted(byte_len, now_ms) {
                self.outbound
                    .push_back(OutboundFrame::normal(ChannelFrame::Json(ack_json(
                        received,
                    ))));
            }
        }

        // 5. Post-welcome dispatch.
        match frame {
            ChannelFrame::Bytes { stream, data } => match self.requests.on_bytes(stream, &data) {
                RequestInboundOutcome::Handled {
                    events,
                    outbound_json,
                } => {
                    self.push_request_outcomes(events, outbound_json, now_ms);
                }
                RequestInboundOutcome::Unmatched => {
                    self.events.push_back(SessionEvent::UnmatchedBytes {
                        generation: self.generation,
                        stream,
                        data,
                    });
                }
            },
            ChannelFrame::Json(value) => self.handle_post_welcome_json(value, now_ms),
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Disconnect, transport drop, and timer progression
    // -----------------------------------------------------------------------

    /// Notifies the engine that the underlying transport closed for `generation`.
    /// Returns the exact reconnect strategy matching `HostLink.ended()`.
    pub fn on_transport_closed(
        &mut self,
        generation: u64,
        now_ms: u64,
    ) -> Result<ReconnectPlan, SessionError> {
        self.check_generation(generation)?;
        let was_welcomed = self.welcome.is_some();
        let was_taking = matches!(
            self.phase,
            SessionPhase::Connecting {
                asked_resume: true,
                ..
            }
        );
        let reason = self.closing_reason.take();

        self.welcome_deadline_ms = None;
        if let Some(ka) = self.keepalive.as_mut() {
            ka.stop();
        }
        self.keepalive = None;
        self.acks.pause();
        self.requests.detach();
        if self.pre_adopt_rpc.take().is_some() {
            self.events.push_back(SessionEvent::PreAdoptError {
                generation: self.generation,
                error: PortError::unavailable("closed"),
            });
        }

        let kept = (was_welcomed || was_taking)
            && reason.is_none()
            && self.resumable
            && self.resume_token.is_some();

        if kept {
            let expires_at = now_ms.saturating_add(self.config.resume_window_ms);
            self.welcome = None;
            self.phase = SessionPhase::Detached {
                dropped_at_ms: now_ms,
                resume_expires_at_ms: expires_at,
            };
            self.events.push_back(SessionEvent::Disconnected {
                generation: self.generation,
                reason: None,
                resumable: true,
                resume_expires_at_ms: Some(expires_at),
            });
            return Ok(ReconnectPlan::ResumeWithin {
                generation: self.generation,
                resume_expires_at_ms: expires_at,
            });
        }

        let closed_gen = self.generation;
        if was_welcomed || was_taking {
            self.lose_session(PortError::unavailable("The host is gone"));
        } else {
            self.welcome = None;
            self.bump_generation();
        }

        self.events.push_back(SessionEvent::Disconnected {
            generation: closed_gen,
            reason,
            resumable: false,
            resume_expires_at_ms: None,
        });

        let plan = match reason {
            Some(
                r
                @ (ClosingReason::Removed | ClosingReason::UpdateClient | ClosingReason::Rejected),
            ) => {
                self.phase = SessionPhase::Stopped { reason: r };
                ReconnectPlan::Stopped { reason: r }
            }
            Some(r @ ClosingReason::OtherAccount) => {
                self.phase = SessionPhase::Stopped { reason: r };
                ReconnectPlan::RetryAfter {
                    reason: r,
                    delay_ms: TURNED_AWAY_MS,
                }
            }
            Some(r @ ClosingReason::UpdateHost) => {
                self.phase = SessionPhase::Stopped { reason: r };
                ReconnectPlan::RetryAfter {
                    reason: r,
                    delay_ms: MAX_RETRY_MS,
                }
            }
            other => {
                self.phase = SessionPhase::Idle;
                ReconnectPlan::FreshReconnect { reason: other }
            }
        };
        Ok(plan)
    }

    /// Explicit user/broker disconnect: drops session state, fails pending requests,
    /// closes coordinated data lanes, bumps generation, and enters `Disconnected`.
    pub fn disconnect(&mut self) {
        let old_gen = self.generation;
        let had_transport = matches!(
            self.phase,
            SessionPhase::Connecting { .. } | SessionPhase::Pairing { .. } | SessionPhase::Online
        );
        self.lose_session(PortError::unavailable("Disconnected by client"));
        self.phase = SessionPhase::Disconnected;
        if had_transport {
            self.events.push_back(SessionEvent::CloseTransport {
                generation: old_gen,
            });
        }
        self.events.push_back(SessionEvent::Disconnected {
            generation: old_gen,
            reason: None,
            resumable: false,
            resume_expires_at_ms: None,
        });
    }

    /// Advances all deterministic timers: welcome timeout, resume expiry, keepalive,
    /// ack coalescing, request timeouts, pre-adopt RPC timeout, and data lanes.
    pub fn poll(&mut self, now_ms: u64) {
        // 1. Welcome timeout.
        if let Some(deadline) = self.welcome_deadline_ms
            && now_ms >= deadline
        {
            self.welcome_deadline_ms = None;
            let current_gen = self.generation;
            self.events.push_back(SessionEvent::CloseTransport {
                generation: current_gen,
            });
            let _ = self.on_transport_closed(current_gen, now_ms);
            return;
        }

        // 2. Resume window expiry while detached.
        if let SessionPhase::Detached {
            resume_expires_at_ms,
            ..
        } = self.phase
            && now_ms >= resume_expires_at_ms
        {
            let expired_gen = self.generation;
            self.lose_session(PortError::unavailable("The host session expired"));
            self.phase = SessionPhase::Idle;
            self.events.push_back(SessionEvent::Resync {
                generation: expired_gen,
            });
        }

        // 3. Keepalive progression.
        if let Some(ka) = self.keepalive.as_mut() {
            match ka.poll(now_ms) {
                KeepaliveAction::SendPing => {
                    self.outbound
                        .push_back(OutboundFrame::high(ChannelFrame::Json(ping_json())));
                }
                KeepaliveAction::EarlyCompare => {
                    self.events.push_back(SessionEvent::EarlyPathCompare {
                        generation: self.generation,
                    });
                }
                KeepaliveAction::Silent => {
                    let current_gen = self.generation;
                    self.events.push_back(SessionEvent::KeepaliveTimeout {
                        generation: current_gen,
                    });
                    self.events.push_back(SessionEvent::CloseTransport {
                        generation: current_gen,
                    });
                }
                KeepaliveAction::None => {}
            }
        }

        // 4. Deferred ack flush.
        if self.is_online()
            && self.resumable
            && let Some(received) = self.acks.poll(now_ms)
        {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(ack_json(
                    received,
                ))));
        }

        // 5. Pre-adopt RPC timeout.
        if let Some(pre) = self.pre_adopt_rpc
            && now_ms >= pre.deadline_ms
        {
            self.pre_adopt_rpc = None;
            self.events.push_back(SessionEvent::PreAdoptError {
                generation: self.generation,
                error: PortError::timeout("timeout"),
            });
        }

        // 6. Pending request timeouts.
        let (timed_out, cancels) = self.requests.poll_timeouts(now_ms);
        if !timed_out.is_empty() || !cancels.is_empty() {
            self.push_request_outcomes(timed_out, cancels, now_ms);
        }

        // 7. Data lane timers.
        for ev in self.data_lanes.poll(now_ms) {
            self.events.push_back(SessionEvent::DataLane(ev));
        }
    }

    /// Returns the earliest monotonic timestamp (ms) at which `poll()` needs to run.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        let resume_deadline = match self.phase {
            SessionPhase::Detached {
                resume_expires_at_ms,
                ..
            } => Some(resume_expires_at_ms),
            _ => None,
        };
        let candidates = [
            self.welcome_deadline_ms,
            resume_deadline,
            self.keepalive
                .as_ref()
                .and_then(KeepaliveState::next_deadline_ms),
            self.acks.next_deadline_ms(),
            self.pre_adopt_rpc.map(|p| p.deadline_ms),
            self.requests.next_deadline_ms(),
            self.data_lanes.next_deadline_ms(),
        ];
        candidates.into_iter().flatten().min()
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn check_generation(&self, generation: u64) -> Result<(), SessionError> {
        if generation != self.generation {
            return Err(SessionError::StaleGeneration {
                expected: self.generation,
                actual: generation,
            });
        }
        Ok(())
    }

    fn bump_generation(&mut self) {
        self.generation = self.generation.saturating_add(1);
    }

    fn reset_session_state(&mut self) {
        self.welcome = None;
        self.welcome_deadline_ms = None;
        self.closing_reason = None;
        self.resume_token = None;
        self.resumable = false;
        self.standby_supported = false;
        self.keepalive = None;
        self.pre_adopt_rpc = None;
        self.sent_pace_ms = 0;
        self.acks.reset();
    }

    fn lose_session(&mut self, error: PortError) {
        let old_gen = self.generation;
        let had_session = self.welcome.is_some()
            || self.resume_token.is_some()
            || self.requests.pending_count() > 0
            || self.requests.active_download_count() > 0
            || self.data_lanes.active_count() > 0;

        if self.pre_adopt_rpc.take().is_some() {
            self.events.push_back(SessionEvent::PreAdoptError {
                generation: old_gen,
                error: error.clone(),
            });
        }
        for ev in self.requests.lose(error) {
            self.emit_request_event(old_gen, ev);
        }
        for lane_ev in self.data_lanes.close_generation(old_gen) {
            self.events.push_back(SessionEvent::DataLane(lane_ev));
        }
        self.reset_session_state();
        self.bump_generation();
        if had_session {
            self.events.push_back(SessionEvent::SessionLost {
                generation: old_gen,
            });
        }
    }

    fn handle_pre_welcome(&mut self, frame: ChannelFrame, now_ms: u64) {
        let ChannelFrame::Json(value) = frame else {
            if matches!(
                self.phase,
                SessionPhase::Connecting {
                    taken_over: true,
                    ..
                }
            ) {
                return;
            }
            self.fail_protocol("Unexpected binary frame before welcome");
            return;
        };

        // Handle discovery `pair-nonce` before welcome.
        if self.phase
            == (SessionPhase::Pairing {
                discovery: Some(DiscoveryStep::AwaitNonce),
            })
        {
            if let Some(host_nonce) = parse_pair_nonce(&value) {
                self.phase = SessionPhase::Pairing {
                    discovery: Some(DiscoveryStep::AwaitReveal),
                };
                self.events.push_back(SessionEvent::DiscoveryNonce {
                    generation: self.generation,
                    host_nonce,
                });
            } else {
                self.fail_protocol("Expected valid pair-nonce during discovery pairing");
            }
            return;
        }

        let Some(welcome) = parse_welcome(&value) else {
            if matches!(
                self.phase,
                SessionPhase::Connecting {
                    taken_over: true,
                    ..
                }
            ) {
                // Skip pre-welcome messages left over on a promoted standby connection.
                return;
            }
            self.fail_protocol("Host answered hello with invalid welcome");
            return;
        };

        // Discovery pairing must not accept welcome before the user confirmed matching codes.
        if let SessionPhase::Pairing {
            discovery: Some(step),
        } = self.phase
            && step != DiscoveryStep::Confirmed
        {
            self.fail_protocol("Host sent welcome before discovery confirmation");
            return;
        }

        let asked_resume = matches!(
            self.phase,
            SessionPhase::Connecting {
                asked_resume: true,
                ..
            }
        );
        let resumed = asked_resume && self.resume_token.is_some() && welcome.resumed.is_some();

        // If we asked to resume an existing session and the host started fresh instead,
        // discard the stale generation cleanly before activating the new welcome.
        if asked_resume && !resumed {
            let old_gen = self.generation;
            self.lose_session(PortError::new(
                PortErrorCode::HostRestarted,
                "The host started a new session",
            ));
            self.events.push_back(SessionEvent::Resync {
                generation: old_gen,
            });
        }

        let host_read_request = if resumed {
            welcome.resumed.as_ref().map_or(0, |r| r.request)
        } else {
            0
        };

        self.welcome_deadline_ms = None;
        self.resume_token = welcome.resume.clone();
        self.resumable = welcome.protocol >= RESUME_VERSION;
        self.standby_supported = welcome.has_feature(STANDBY_FEATURE);
        if !resumed {
            self.sent_pace_ms = 0;
            self.acks.reset();
        }
        if welcome.protocol >= KEEPALIVE_VERSION {
            let timings = if self.via_relay {
                self.config.relay_keepalive
            } else {
                self.config.direct_keepalive
            };
            let mut ka = KeepaliveState::new(timings, now_ms);
            if self.requests.pending_count() > 0 || self.requests.active_download_count() > 0 {
                ka.set_waiting(true, now_ms);
            }
            self.keepalive = Some(ka);
        } else {
            self.keepalive = None;
        }

        self.welcome = Some(welcome.clone());
        self.phase = SessionPhase::Online;

        self.events.push_back(SessionEvent::Welcomed {
            generation: self.generation,
            welcome,
            resumed,
        });

        // Attach requests and replay anything the host did not read.
        let replayed = self.requests.attach(host_read_request);
        for frame in replayed {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(frame)));
        }
        self.sync_keepalive_waiting(now_ms);
    }

    fn handle_post_welcome_json(&mut self, value: Value, now_ms: u64) {
        let Some(obj) = value.as_object() else {
            return;
        };

        // Intercept id=0 pre-adopt management RPC answer if active.
        if self.pre_adopt_rpc.is_some()
            && obj.get("id").and_then(parse_safe_u64) == Some(0)
            && matches!(
                obj.get("type").and_then(Value::as_str),
                Some("response" | "error")
            )
        {
            self.pre_adopt_rpc = None;
            if obj.get("type").and_then(Value::as_str) == Some("response") {
                self.events.push_back(SessionEvent::PreAdoptResponse {
                    generation: self.generation,
                    result: obj.get("result").cloned().unwrap_or(Value::Null),
                });
            } else {
                let error = obj
                    .get("error")
                    .and_then(parse_port_error)
                    .unwrap_or_else(|| PortError::internal("internal"));
                self.events.push_back(SessionEvent::PreAdoptError {
                    generation: self.generation,
                    error,
                });
            }
            return;
        }

        if is_p2p_message(&value) {
            if let Some(signal) = parse_p2p_signal(&value) {
                self.events.push_back(SessionEvent::P2pSignal {
                    generation: self.generation,
                    signal,
                });
            }
            return;
        }

        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            return;
        };

        match msg_type {
            "addresses" => {
                if let Some(raw) = obj.get("addresses") {
                    self.events.push_back(SessionEvent::AddressesUpdated {
                        generation: self.generation,
                        addresses: parse_addresses(raw),
                    });
                }
                return;
            }
            "renamed" => {
                if let Some(name) = parse_renamed(&value) {
                    self.events.push_back(SessionEvent::DeviceRenamed {
                        generation: self.generation,
                        name,
                    });
                }
                return;
            }
            "host.renamed" => {
                if let Some(name) = parse_host_renamed(&value) {
                    self.events.push_back(SessionEvent::HostRenamed {
                        generation: self.generation,
                        name,
                    });
                }
                return;
            }
            "relay" => {
                if let Some(moved) = parse_relay_moved(&value) {
                    self.events.push_back(SessionEvent::RelayMoved {
                        generation: self.generation,
                        relay: moved,
                    });
                }
                return;
            }
            "relay.regions" => {
                if self
                    .welcome
                    .as_ref()
                    .is_some_and(|w| w.has_feature(REGIONS_CHANNEL_FEATURE))
                    && let Some(message) = parse_relay_regions(&value)
                {
                    self.events.push_back(SessionEvent::RelayRegions {
                        generation: self.generation,
                        message,
                    });
                }
                return;
            }
            "relay.own" => {
                if let Some(main) = self.config.main_relay_origin.as_deref()
                    && let Some(message) = parse_relay_own(&value, main)
                {
                    self.events.push_back(SessionEvent::RelayOwn {
                        generation: self.generation,
                        message,
                    });
                }
                return;
            }
            "terminal" => {
                if let Some(allowed) = parse_terminal_access(&value) {
                    self.events.push_back(SessionEvent::TerminalAccessChanged {
                        generation: self.generation,
                        allowed,
                    });
                }
                return;
            }
            "terminals.restarted" => {
                if let Some(ids) = parse_terminals_restarted(&value) {
                    self.events.push_back(SessionEvent::TerminalsRestarted {
                        generation: self.generation,
                        ids,
                    });
                }
                return;
            }
            "resync" => {
                self.events.push_back(SessionEvent::Resync {
                    generation: self.generation,
                });
                return;
            }
            "standby" => {
                self.events.push_back(SessionEvent::StandbyReady {
                    generation: self.generation,
                });
                return;
            }
            "event" => {
                if let Some(event) = obj.get("event").cloned() {
                    self.events.push_back(SessionEvent::HostEvent {
                        generation: self.generation,
                        event,
                    });
                }
                return;
            }
            _ if is_session_owned_type(msg_type) => {
                return;
            }
            _ => {}
        }

        match self.requests.on_json(&value) {
            RequestInboundOutcome::Handled {
                events,
                outbound_json,
            } => {
                self.push_request_outcomes(events, outbound_json, now_ms);
            }
            RequestInboundOutcome::Unmatched => {
                if matches!(msg_type, "stream.end" | "stream.cancel") {
                    self.events.push_back(SessionEvent::UnmatchedStreamControl {
                        generation: self.generation,
                        message: value,
                    });
                } else {
                    self.events.push_back(SessionEvent::HostMessage {
                        generation: self.generation,
                        message: value,
                    });
                }
            }
        }
    }

    fn push_request_outcomes(
        &mut self,
        events: Vec<RequestEvent>,
        outbound_json: Vec<Value>,
        now_ms: u64,
    ) {
        let current_gen = self.generation;
        for frame in outbound_json {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(frame)));
        }
        for ev in events {
            self.emit_request_event(current_gen, ev);
        }
        self.sync_keepalive_waiting(now_ms);
    }

    fn emit_request_event(&mut self, generation: u64, event: RequestEvent) {
        match event {
            RequestEvent::Response { id, result } => {
                self.events.push_back(SessionEvent::Response {
                    generation,
                    id,
                    result,
                });
            }
            RequestEvent::ResponseWithStreams {
                id,
                result,
                streams,
            } => {
                self.events.push_back(SessionEvent::ResponseWithStreams {
                    generation,
                    id,
                    result,
                    streams,
                });
            }
            RequestEvent::Error { id, error } => {
                self.events.push_back(SessionEvent::RpcError {
                    generation,
                    id,
                    error,
                });
            }
        }
    }

    fn sync_keepalive_waiting(&mut self, now_ms: u64) {
        if let Some(ka) = self.keepalive.as_mut() {
            ka.set_waiting(self.requests.is_waiting(), now_ms);
        }
    }

    fn fail_protocol(&mut self, detail: &'static str) {
        let current_gen = self.generation;
        self.welcome_deadline_ms = None;
        self.events.push_back(SessionEvent::ProtocolError {
            generation: current_gen,
            detail,
        });
        self.events.push_back(SessionEvent::CloseTransport {
            generation: current_gen,
        });
    }
}
