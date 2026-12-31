//! Native local TCP port forwarding over an existing generation-scoped `RemoteHub` transport.
//!
//! Grounded directly in:
//! - `src/remote-host/client-tunnels.ts` (`ClientForwardsManager` over Data Lane `core:forward`)
//! - `src/remote-host/client-forwards.ts` & `src/remote-host/forward-http.ts` (`ClientForwards`
//!   session dev-server forwarding with preferred-port fallback & HTTP/1.x header rewriting)
//! - `native/desktop/preview/live-remote-tunnels.ts` (`LiveRemoteTunnelsService` & `TunnelsService`)
//!
//! The desktop broker owns the underlying `RemoteHub` connection and supplies a [`FrameTransport`]
//! (callback or channel) plus [`RemoteTunnelsHub`] / [`ForwardTransport`] hooks, feeding inbound
//! frames keyed by `(host_id, generation)` and disconnect/resync events into this module.

pub mod client;
pub mod forwards;
pub mod mux;
pub mod service;
pub mod validate;

#[cfg(test)]
mod tests;

pub use client::{
    ClientForwardsManager, ClientForwardsManagerOptions, LoopbackBindFn, OpenClientTunnelParams,
    OpenDataStreamFn, default_bind_loopback,
};
pub use forwards::{
    BrowserForward, CallbackForwardTransport, ClientForwards, ClientForwardsOptions,
    ForwardPortMapping, ForwardTransport, GenerationClientForwards, HttpForwardRewriter,
    MAX_PENDING_BYTES, MIN_PREFERRED_FORWARD_PORT, SendBytesOutcome, probe_loopback_port,
};
pub use mux::{
    BYTES_PER_FRAME, BoundedChannelFrameTransport, CallbackFrameTransport, CancelListenerGuard,
    CancelToken, ChannelFrameTransport, CoreLaneService, DEFAULT_OPEN_TIMEOUT,
    DEFAULT_STREAM_WINDOW_BYTES, FrameTransport, GenerationMuxRouter, HostGeneration, LaneTarget,
    MAX_LANE_META_BYTES, MAX_LANE_STREAMS, MAX_STREAM_WINDOW_BYTES, MuxStreamHandle,
    OpenStreamOptions, OutboundFrame, RoutedFrame, StreamEvent,
};
pub use service::{
    DEFAULT_PORTS_READ_TIMEOUT, DiscoverPortsFn, LiveRemoteTunnelsOptions,
    LiveRemoteTunnelsService, MAX_PORTS_RESPONSE_BYTES, RemoteDataControlPort,
    RemoteHostForwardSettings, RemoteHostInfo, RemoteHubEvent, RemoteTunnelsHub, TunnelsService,
    UserForwardsStatus, WireHostTunnelsSnapshot, discover_remote_loopback_ports,
};
pub use validate::{
    ActiveUserForwardTunnel, ClassifiedHost, ClientForwardTunnel, CustomForwardTarget,
    DiscoveredLoopbackPort, HostAddressKind, LOOPBACK_V4, LOOPBACK_V6, MAX_ACTIVE_FORWARDS,
    MAX_DISCOVERED_PORTS, MAX_USER_FORWARDS_PER_DEVICE, PortError, RemoteForwardTunnel, TunnelVia,
    classify_host, is_loopback_forward_host, is_loopback_literal, is_valid_forward_host,
    is_valid_forward_port, map_tunnel_error_code, parse_custom_forward_target,
    parse_discovered_loopback_ports, sanitize_active_forwards, sanitize_label, sanitize_ports,
    sanitize_process_name,
};
