//! Desktop remote host session wire engine grounded in `src/remote-host/client.ts`
//! (`HostSession`, `HostLink`, `LinkRequests`, `ClientDataLane`) and
//! `src/shared/remote/*`.
//!
//! Sits strictly above authenticated, decrypted channel frames (`ChannelFrame`)
//! and below the desktop broker: no socket I/O, no Noise cipher, no secret or
//! credential persistence, and no background threads.

pub mod data_lane;
mod engine;
pub mod keepalive;
pub mod protocol;
mod requests;

#[cfg(test)]
mod tests;

use serde_json::Value;

pub use data_lane::{
    CoreLaneService, DATA_LANE_IDLE_MS, DEFAULT_STREAM_WINDOW_BYTES, DataLaneControlMessage,
    DataLaneCoordinator, DataLaneError, DataLaneEvent, DataLaneRelayPolicy, DataLaneSession,
    FALLBACK_RATE_LIMIT_BYTES_PER_SEC, LaneTarget, MAX_LANE_META_BYTES, MAX_LANE_STREAMS,
    MAX_STREAM_WINDOW_BYTES, parse_data_lane_message,
};
pub use engine::{
    DiscoveryStep, HostSessionEngine, ReconnectPlan, SessionConfig, SessionError, SessionEvent,
    SessionPhase,
};
pub use keepalive::{
    ACK_BYTES, ACK_EVERY, ACK_MS, Acknowledger, DIRECT_WAITING_ANSWER_MS, DIRECT_WAITING_QUIET_MS,
    KeepaliveAction, KeepaliveState, KeepaliveTimings, RELAY_WAITING_ANSWER_MS,
    RELAY_WAITING_EARLY_COMPARE_MS, RELAY_WAITING_QUIET_MS,
};
pub use protocol::{
    ACCOUNT_ATTACH_FEATURE, ARCHIVED_SESSIONS_LAZY_FEATURE, BACKGROUND_PACE_MS,
    BACKGROUND_RESUME_MS, BROWSER_FEATURE, BYTES_FEATURE, BYTES_PER_FRAME, ClientInfo,
    ClosingReason, DATA_LANE_FEATURE, DEVICE_LIST_WATCH_FEATURE, DirectAddress,
    FILE_TRANSFER_FEATURE, HOST_FS_FEATURE, Hello, HelloRole, HostRegionRtt, HostRelay,
    IMAGE_REFS_FEATURE, KEEPALIVE_VERSION, LOAD_FEATURE, MANUAL_UNREAD_FEATURE,
    MAX_CHANNEL_MESSAGE_BYTES, MAX_PACE_MS, MAX_WELCOME_ADDRESSES, MIN_PROTOCOL_VERSION,
    OwnRelayEndpoint, P2P_DATA_FEATURE, P2P_FEATURE, P2pSignal, PATCH_IMAGE_REFS_FEATURE,
    PROMOTE_TIMEOUT_MS, PROTOCOL_VERSION, PairGroup, PairingDeviceHello, PortError, PortErrorCode,
    ProtocolRange, REGIONS_CHANNEL_FEATURE, RESPONSE_STREAM_FEATURE, RESUME_MS, RESUME_VERSION,
    RelayGroup, RelayOwnEntry, RelayOwnMessage, RelayOwnPrimary, RelayPolicy, RelayPreferMessage,
    RelayRegionsMessage, RelayRoutingMode, ResumeRequest, SESSION_AUTHORIZED_ROOT_FEATURE,
    SESSION_EXISTING_WORKTREE_FEATURE, SESSION_LIST_DELTA_FEATURE, SESSION_SCOPE_FEATURE,
    STANDBY_FEATURE, STRUCTURED_DIFF_FEATURE, SignedRegionList, StandbyRequest,
    TOOL_DIGESTS_FEATURE, TOOL_OUTPUT_APPEND_FEATURE, WELCOME_TIMEOUT_MS, Welcome, WelcomeDaemon,
    WelcomeDaemonClientInfo, WelcomeDevice, WelcomeHost, WelcomeResumed, desktop_hello_features,
    normalize_device_name, pair_code, pair_commit_digest, parse_addresses, parse_closing,
    parse_direct_address, parse_hello, parse_host_relay, parse_p2p_signal, parse_port_error,
    parse_relay_moved, parse_relay_own, parse_relay_regions, parse_welcome,
};

/// Decrypted channel message matching `ChannelMessage` in `src/shared/remote/channel.ts`.
#[derive(Debug, Clone, PartialEq)]
pub enum ChannelFrame {
    Json(Value),
    Bytes { stream: u32, data: Vec<u8> },
}

/// Priority hint matching `ChannelSendOptions.priority` (`ping`/`pong` overtake bulk frames).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramePriority {
    High,
    Normal,
}

/// Outbound decrypted channel frame ready for the caller's channel/transport writer.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboundFrame {
    pub priority: FramePriority,
    pub frame: ChannelFrame,
}

impl OutboundFrame {
    pub fn normal(frame: ChannelFrame) -> Self {
        Self {
            priority: FramePriority::Normal,
            frame,
        }
    }

    pub fn high(frame: ChannelFrame) -> Self {
        Self {
            priority: FramePriority::High,
            frame,
        }
    }
}
