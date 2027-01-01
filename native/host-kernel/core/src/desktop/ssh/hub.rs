//! Unified generation-safe SSH/WSL remote-host connection hub (`SshHostHub`).
//!
//! Integrates existing crate drivers directly with no new wire protocol layer:
//! - [`super::channel::ChannelManager`] for authorized OpenSSH / WSL daemon transport and
//!   optional `kettu ssh-setup` bootstrap verification.
//! - [`crate::transport::channel`] for authenticated `Noise_IK_25519_AESGCM_SHA256` handshakes
//!   and padded/compressed framed channels.
//! - [`crate::transport::session::HostSessionEngine`] for control-lane `hello`/`welcome`,
//!   v2 session resume, keepalive, acks, RPC/follow messages, and streamed responses.
//! - [`super::tunnels`] (`RemoteTunnelsHub`, `RemoteDataControlPort`, `GenerationMuxRouter`,
//!   and `GenerationClientForwards`) for Data Lane port tunnels and session dev-server forwards.
//!
//! Construction has zero side effects. Calling [`SshHostHub::connect`] or
//! [`SshHostHub::start_background`] launches one worker-owned thread managing lifecycle,
//! keepalive, and reconnect; dropping or closing the hub tears down all children, tunnels,
//! forwards, and worker threads cleanly.

mod data_lane;
pub mod driver;
pub mod types;
mod worker;

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::channel::CancelToken as ChannelCancelToken;
use super::tunnels::{
    BrowserForward, DiscoveredLoopbackPort, LaneTarget as TunnelLaneTarget, MuxStreamHandle,
    OpenStreamOptions, PortError as TunnelPortError, RemoteDataControlPort,
    RemoteHostForwardSettings, RemoteHostInfo, RemoteTunnelsHub, TunnelVia, UserForwardsStatus,
    parse_discovered_loopback_ports, sanitize_active_forwards,
};

pub use driver::{ByteChannelDriver, ChannelManagerDriver};
pub use types::{
    ALLOWED_REMOTE_TERMINAL_METHODS, DEFAULT_EVENT_QUEUE_CAPACITY, DEFAULT_HANDSHAKE_TIMEOUT,
    DEFAULT_RECONNECT_INITIAL_DELAY, DEFAULT_RECONNECT_MAX_DELAY, DEFAULT_REQUEST_TIMEOUT,
    HubError, HubEvent, HubIdentity, HubSnapshot, HubState, MAX_SAFE_GENERATION, ReconnectPolicy,
    RpcResponse, SanitizedError, SshHostHubConfig, decode_canonical_x25519_key, derive_host_id,
};
pub use worker::HubEventSubscription;

use worker::{ConnectWaiter, HubInner, RpcWaiter, SyncReply, WorkerInput};

/// Single generation-safe remote-host connection object for an authorized SSH or WSL daemon.
///
/// Implements [`RemoteTunnelsHub`] directly so callers can attach
/// [`super::tunnels::LiveRemoteTunnelsService`] or [`super::tunnels::TunnelsService`] without
/// adapter boilerplate.
pub struct SshHostHub {
    inner: Arc<HubInner>,
}

impl SshHostHub {
    /// Only an authenticated welcome may establish same-account handoff eligibility.
    pub fn same_account(&self, profile: &std::path::Path, generation: u64) -> bool {
        use crate::desktop::account::store::{AccountLoadState, read_account_state};
        let snapshot = self.snapshot();
        snapshot.state == HubState::Online && generation != 0 && snapshot.generation == generation
            && snapshot.welcome.and_then(|w| w.account).is_some_and(|id|
                !id.is_empty() && matches!(read_account_state(profile), AccountLoadState::SignedIn(a) if a.profile.id == id))
    }

    /// Constructs a new hub with zero I/O, thread, or subprocess side effects.
    ///
    /// Performs pure preflight validation and fails closed with [`HubError::UnsupportedCredential`]
    /// (`can_fallback_to_host() == true`) when an unsupported SSH credential mode is requested.
    pub fn new(config: SshHostHubConfig) -> Result<Self, HubError> {
        Self::new_after(config, 0)
    }

    /// Constructs a new hub with zero side effects whose first and all later session generations
    /// are strictly above `generation_floor` while staying within [`MAX_SAFE_GENERATION`].
    pub fn new_after(config: SshHostHubConfig, generation_floor: u64) -> Result<Self, HubError> {
        Self::with_drivers_after(
            config,
            generation_floor,
            Arc::new(ChannelManagerDriver::new()),
            Arc::new(ChannelManagerDriver::new()),
        )
    }

    /// Constructs a hub with custom byte-channel drivers (for deterministic tests substituting
    /// only the subprocess byte stream while exercising the real Noise, session, and tunnel stack).
    pub fn with_drivers(
        config: SshHostHubConfig,
        control_driver: Arc<dyn ByteChannelDriver>,
        data_driver: Arc<dyn ByteChannelDriver>,
    ) -> Result<Self, HubError> {
        Self::with_drivers_after(config, 0, control_driver, data_driver)
    }

    /// Constructs a hub with custom byte-channel drivers and an explicit generation floor.
    pub fn with_drivers_after(
        mut config: SshHostHubConfig,
        generation_floor: u64,
        control_driver: Arc<dyn ByteChannelDriver>,
        data_driver: Arc<dyn ByteChannelDriver>,
    ) -> Result<Self, HubError> {
        config.validate_and_normalize()?;
        if generation_floor >= MAX_SAFE_GENERATION {
            return Err(HubError::InvalidConfig("generation_floor_overflow"));
        }
        Ok(Self {
            inner: HubInner::new(config, generation_floor, control_driver, data_driver),
        })
    }

    /// Runs a blocking authenticated bootstrap/direct handshake and waits until the host welcomes
    /// the control session (or fails). Once connected, keepalive and reconnect continue under the
    /// worker-owned thread.
    pub fn connect(&self) -> Result<HubSnapshot, HubError> {
        let timeout = self
            .inner
            .config
            .channel
            .bootstrap_timeout
            .saturating_add(self.inner.config.reconnect.handshake_timeout)
            .saturating_add(Duration::from_millis(
                self.inner.config.session.welcome_timeout_ms,
            ));
        self.connect_with_timeout(timeout, None)
    }

    /// Blocking authenticated bootstrap handshake with explicit deadline and cooperative cancel.
    pub fn connect_with_timeout(
        &self,
        timeout: Duration,
        cancel: Option<&ChannelCancelToken>,
    ) -> Result<HubSnapshot, HubError> {
        if cancel.is_some_and(ChannelCancelToken::is_cancelled) {
            return Err(HubError::Cancelled);
        }
        {
            let shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(HubError::Closed);
            }
            if shared.generation_exhausted {
                return Err(HubError::Protocol("generation_overflow"));
            }
            if shared.state == HubState::Online {
                drop(shared);
                return Ok(self.snapshot());
            }
        }
        self.inner.ensure_worker_started()?;
        let waiter = Arc::new(ConnectWaiter::new());
        if !self.inner.inbox.push(WorkerInput::Connect {
            waiter: Some(Arc::clone(&waiter)),
            enable_background: false,
        }) {
            return Err(HubError::Closed);
        }
        match waiter.wait_timeout_cancel(timeout, cancel) {
            Ok(result) => result,
            Err(HubError::Cancelled) => {
                self.inner.cancel_inflight_attempt();
                Err(HubError::Cancelled)
            }
            Err(err) => Err(err),
        }
    }

    /// Starts the worker thread and connects asynchronously in the background with automatic
    /// reconnect and keepalive.
    pub fn start_background(&self) -> Result<(), HubError> {
        {
            let shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(HubError::Closed);
            }
            if shared.generation_exhausted {
                return Err(HubError::Protocol("generation_overflow"));
            }
        }
        self.inner.ensure_worker_started()?;
        if !self.inner.inbox.push(WorkerInput::Connect {
            waiter: None,
            enable_background: true,
        }) {
            return Err(HubError::Closed);
        }
        Ok(())
    }

    /// Triggers an immediate reconnect attempt (cancelling backoff or resuming after `disconnect`).
    pub fn reconnect(&self) -> Result<(), HubError> {
        {
            let shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(HubError::Closed);
            }
            if shared.generation_exhausted {
                return Err(HubError::Protocol("generation_overflow"));
            }
        }
        self.inner.ensure_worker_started()?;
        if !self.inner.inbox.push(WorkerInput::Reconnect) {
            return Err(HubError::Closed);
        }
        Ok(())
    }

    /// Cleanly disconnects the active control and data lanes and pauses automatic reconnect.
    pub fn disconnect(&self) {
        self.inner.disconnect();
    }

    /// Permanently closes the hub, reaps all subprocesses, closes all tunnels/forwards,
    /// fails pending requests, and joins worker and reader threads. Idempotent.
    pub fn close(&self) {
        self.inner.close();
    }

    /// Returns a sanitized snapshot of current connection state (never includes keys or tokens).
    pub fn snapshot(&self) -> HubSnapshot {
        self.inner.snapshot()
    }

    pub fn device_id(&self) -> &str {
        self.inner.config.identity.device_id()
    }

    pub fn host_id(&self) -> Option<String> {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .host_id
            .clone()
    }

    pub fn is_online(&self) -> bool {
        let shared = self
            .inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        !shared.closed && shared.state == HubState::Online
    }

    /// Returns the active generation only when the control session is currently online.
    pub fn online_generation(&self) -> Option<u64> {
        let shared = self
            .inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (!shared.closed && shared.state == HubState::Online).then_some(shared.generation)
    }

    /// Subscribes to sanitized lifecycle, follow/host, and terminal events.
    pub fn subscribe(&self) -> HubEventSubscription {
        self.inner.subscribe()
    }

    /// Returns a generation-pinned request channel bound to the currently online session.
    pub fn request_channel(&self) -> Result<HubRequestChannel, HubError> {
        let shared = self
            .inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if shared.closed {
            return Err(HubError::Closed);
        }
        if shared.state != HubState::Online {
            return Err(HubError::NotOnline);
        }
        let host_id = shared.host_id.clone().ok_or(HubError::NotOnline)?;
        Ok(HubRequestChannel {
            host_id,
            generation: shared.generation,
            hub: Arc::downgrade(&self.inner),
            default_timeout: self.inner.config.reconnect.default_request_timeout,
        })
    }

    /// Sends a generation-fenced control-lane RPC request and blocks for the response.
    pub fn request(
        &self,
        generation: u64,
        method: impl Into<String>,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<RpcResponse, HubError> {
        dispatch_rpc(
            &self.inner,
            generation,
            method.into(),
            params,
            timeout.unwrap_or(self.inner.config.reconnect.default_request_timeout),
        )
    }

    /// Cancels an in-flight RPC by `caller_id` for `generation`.
    pub fn cancel_request(&self, generation: u64, caller_id: i64) -> Result<bool, HubError> {
        self.inner.require_worker_running()?;
        let reply = Arc::new(SyncReply::new());
        if !self.inner.inbox.push(WorkerInput::CancelRpc {
            generation,
            caller_id,
            reply: Arc::clone(&reply),
        }) {
            return Err(HubError::Closed);
        }
        reply.wait().unwrap_or(Err(HubError::Closed))
    }

    /// Sends a generation-fenced one-way `{ type: "notify", method, params }` message
    /// (for follow/activity subscriptions and fire-and-forget host notifications).
    pub fn notify(
        &self,
        generation: u64,
        method: impl Into<String>,
        params: Value,
    ) -> Result<(), HubError> {
        dispatch_notify(&self.inner, generation, method.into(), params)
    }

    /// Adjusts host follow/patch pacing interval (`{ type: "pace", ms }`) on a resumable session.
    pub fn send_pace(&self, generation: u64, ms: u64) -> Result<bool, HubError> {
        self.inner.require_worker_running()?;
        let reply = Arc::new(SyncReply::new());
        if !self.inner.inbox.push(WorkerInput::SendPace {
            generation,
            ms,
            reply: Arc::clone(&reply),
        }) {
            return Err(HubError::Closed);
        }
        reply.wait().unwrap_or(Err(HubError::Closed))
    }

    /// Sends `{ type: "rename", name }` on an online session.
    pub fn send_rename(&self, generation: u64, name: impl Into<String>) -> Result<(), HubError> {
        self.inner.require_worker_running()?;
        let reply = Arc::new(SyncReply::new());
        if !self.inner.inbox.push(WorkerInput::SendRename {
            generation,
            name: name.into(),
            reply: Arc::clone(&reply),
        }) {
            return Err(HubError::Closed);
        }
        reply.wait().unwrap_or(Err(HubError::Closed))
    }

    /// Triggers an immediate keepalive ping (for example after system wake).
    pub fn ping_now(&self, generation: u64) -> Result<bool, HubError> {
        self.inner.require_worker_running()?;
        let reply = Arc::new(SyncReply::new());
        if !self.inner.inbox.push(WorkerInput::PingNow {
            generation,
            reply: Arc::clone(&reply),
        }) {
            return Err(HubError::Closed);
        }
        reply.wait().unwrap_or(Err(HubError::Closed))
    }

    /// Immediately flushes any pending v2 ack count.
    pub fn flush_ack(&self, generation: u64) -> Result<bool, HubError> {
        self.inner.require_worker_running()?;
        let reply = Arc::new(SyncReply::new());
        if !self.inner.inbox.push(WorkerInput::FlushAck {
            generation,
            reply: Arc::clone(&reply),
        }) {
            return Err(HubError::Closed);
        }
        reply.wait().unwrap_or(Err(HubError::Closed))
    }

    /// Binds a generation-scoped local loopback listener for a session dev-server forward
    /// over the control lane (`ClientForwards`).
    pub fn listen_session_forward(
        &self,
        generation: u64,
        session_id: &str,
        forward: BrowserForward,
        reserved_ports: &[u16],
    ) -> Result<Option<u16>, HubError> {
        let host_id = {
            let shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(HubError::Closed);
            }
            if shared.state != HubState::Online {
                return Err(HubError::NotOnline);
            }
            if shared.generation != generation {
                return Err(HubError::StaleGeneration {
                    active: shared.generation,
                    requested: generation,
                });
            }
            shared.host_id.clone().ok_or(HubError::NotOnline)?
        };
        let forwards = self.inner.client_forwards.get(&host_id, generation).ok_or(
            HubError::StaleGeneration {
                active: self.online_generation().unwrap_or(0),
                requested: generation,
            },
        )?;
        Ok(forwards.listen(session_id, forward, reserved_ports))
    }

    /// Closes all control-lane session dev-server forwards owned by `session_id`.
    pub fn close_session_forwards(&self, session_id: &str) {
        let (host_id, generation) = {
            let shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (shared.host_id.clone(), shared.generation)
        };
        if let Some(hid) = host_id
            && let Some(forwards) = self.inner.client_forwards.get(&hid, generation)
        {
            forwards.close(session_id);
        }
    }
}

impl Drop for SshHostHub {
    fn drop(&mut self) {
        self.close();
    }
}

impl fmt::Debug for SshHostHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let snap = self.snapshot();
        f.debug_struct("SshHostHub")
            .field("state", &snap.state)
            .field("generation", &snap.generation)
            .field("host_id", &snap.host_id)
            .field("device_id", &snap.device_id)
            .field("transport", &snap.transport)
            .finish()
    }
}

/// Generation-pinned request channel handed to desktop hosts/workspace handlers.
///
/// Automatically fails closed with [`HubError::StaleGeneration`] or [`HubError::Closed`] once
/// the underlying session reconnects on a new generation or shuts down.
#[derive(Clone)]
pub struct HubRequestChannel {
    host_id: String,
    generation: u64,
    hub: Weak<HubInner>,
    default_timeout: Duration,
}

impl HubRequestChannel {
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_active(&self) -> bool {
        let Some(inner) = self.hub.upgrade() else {
            return false;
        };
        let shared = inner.shared.lock().unwrap_or_else(PoisonError::into_inner);
        !shared.closed
            && shared.state == HubState::Online
            && shared.generation == self.generation
            && shared.host_id.as_deref() == Some(self.host_id.as_str())
    }

    /// Sends a standard host-protocol RPC, rejecting `terminals.*` methods so terminal policy
    /// enforcement in [`Self::terminal_request`] cannot be bypassed.
    pub fn request(
        &self,
        method: impl Into<String>,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<RpcResponse, HubError> {
        let method = method.into();
        if method.is_empty() {
            return Err(HubError::InvalidConfig("empty_rpc_method"));
        }
        if method.starts_with("terminals.") {
            return Err(HubError::OperationRestricted("use_terminal_request"));
        }
        let inner = self.upgrade_checked()?;
        dispatch_rpc(
            &inner,
            self.generation,
            method,
            params,
            timeout.unwrap_or(self.default_timeout),
        )
    }

    pub(super) fn upload(
        &self,
        method: &str,
        params: Value,
        bytes: Vec<u8>,
    ) -> Result<Value, HubError> {
        let inner = self.upgrade_checked()?;
        dispatch_rpc_with_upload(
            &inner,
            self.generation,
            method.to_owned(),
            params,
            Some(bytes),
            self.default_timeout,
        )
        .map(RpcResponse::into_result)
    }

    /// Convenience helper returning only the JSON `result` of an RPC.
    pub fn request_json(
        &self,
        method: impl Into<String>,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, HubError> {
        self.request(method, params, timeout)
            .map(RpcResponse::into_result)
    }

    /// Sends a one-way `{ type: "notify", method, params }` follow/subscription message.
    pub fn notify(&self, method: impl Into<String>, params: Value) -> Result<(), HubError> {
        let inner = self.upgrade_checked()?;
        dispatch_notify(&inner, self.generation, method.into(), params)
    }

    /// Sends an allowlisted remote terminal RPC, enforcing `welcome.terminal` and blocking
    /// arbitrary `command` overrides in `terminals.create` (matching `RemoteHostPort`).
    pub fn terminal_request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, HubError> {
        if !ALLOWED_REMOTE_TERMINAL_METHODS.contains(&method) {
            return Err(HubError::OperationRestricted("terminal_method_not_allowed"));
        }
        let Some(obj) = params.as_object() else {
            return Err(HubError::InvalidConfig("invalid_terminal_params"));
        };
        if method == "terminals.create" && obj.contains_key("command") {
            return Err(HubError::OperationRestricted("terminal_command_forbidden"));
        }
        let inner = self.upgrade_checked()?;
        let allowed = inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .terminal_allowed;
        if !allowed {
            return Err(HubError::OperationRestricted("terminal_not_allowed"));
        }
        dispatch_rpc(
            &inner,
            self.generation,
            method.to_owned(),
            params,
            timeout.unwrap_or(self.default_timeout),
        )
        .map(RpcResponse::into_result)
    }

    fn upgrade_checked(&self) -> Result<Arc<HubInner>, HubError> {
        let inner = self.hub.upgrade().ok_or(HubError::Closed)?;
        let shared = inner.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.closed {
            return Err(HubError::Closed);
        }
        if shared.generation != self.generation {
            return Err(HubError::StaleGeneration {
                active: shared.generation,
                requested: self.generation,
            });
        }
        if shared.host_id.as_deref() != Some(self.host_id.as_str()) {
            return Err(HubError::StaleGeneration {
                active: shared.generation,
                requested: self.generation,
            });
        }
        drop(shared);
        Ok(inner)
    }
}

impl fmt::Debug for HubRequestChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubRequestChannel")
            .field("host_id", &self.host_id)
            .field("generation", &self.generation)
            .finish()
    }
}

struct HubDataControlPort {
    generation: u64,
    host_id: String,
    hub: Weak<HubInner>,
    timeout: Duration,
}

impl HubDataControlPort {
    fn call(&self, method: &str, params: Value) -> Result<Value, TunnelPortError> {
        let inner = self
            .hub
            .upgrade()
            .ok_or_else(|| TunnelPortError::new("session_closed", "Host hub closed"))?;
        {
            let shared = inner.shared.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(TunnelPortError::new("session_closed", "Host hub closed"));
            }
            if shared.state != HubState::Online
                || shared.host_id.as_deref() != Some(self.host_id.as_str())
            {
                return Err(TunnelPortError::new(
                    "agent_unavailable",
                    "Remote host is offline",
                ));
            }
            if shared.generation != self.generation {
                return Err(TunnelPortError::new(
                    "session_closed",
                    "Host session generation changed",
                ));
            }
        }
        dispatch_rpc(
            &inner,
            self.generation,
            method.to_owned(),
            params,
            self.timeout,
        )
        .map(RpcResponse::into_result)
        .map_err(|err| err.to_tunnel_port_error())
    }
}

impl RemoteDataControlPort for HubDataControlPort {
    fn generation(&self) -> u64 {
        self.generation
    }

    fn info(&self) -> Result<RemoteHostInfo, TunnelPortError> {
        let val = self.call("host.info", Value::Null)?;
        Ok(RemoteHostInfo {
            remote_data_control: val
                .get("remoteDataControl")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    fn settings_get(&self) -> Result<RemoteHostForwardSettings, TunnelPortError> {
        let val = self.call("settings.get", Value::Null)?;
        Ok(parse_forward_settings(&val))
    }

    fn settings_update(&self, patch: &Value) -> Result<RemoteHostForwardSettings, TunnelPortError> {
        let val = self.call("settings.update", json!({ "patch": patch }))?;
        Ok(parse_forward_settings(&val))
    }

    fn forwards_status(&self) -> Result<UserForwardsStatus, TunnelPortError> {
        let val = self.call("forwards.status", Value::Null)?;
        parse_forwards_status(val)
    }

    fn disconnect_all_forwards(&self) -> Result<UserForwardsStatus, TunnelPortError> {
        let val = self.call("forwards.disconnectAll", Value::Null)?;
        parse_forwards_status(val)
    }

    fn list_host_ports(&self) -> Result<Vec<DiscoveredLoopbackPort>, TunnelPortError> {
        let val = self.call("forwards.listPorts", Value::Null)?;
        parse_discovered_loopback_ports(&val).ok_or_else(|| {
            TunnelPortError::new(
                "invalid_params",
                "Host returned malformed loopback port list",
            )
        })
    }
}

impl RemoteTunnelsHub for SshHostHub {
    fn settings_generation(&self, host_id: &str) -> Option<u64> {
        let shared = self
            .inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (!shared.closed
            && shared.state == HubState::Online
            && shared.host_id.as_deref() == Some(host_id))
        .then_some(shared.generation)
    }

    fn data_control_port(
        &self,
        host_id: &str,
    ) -> Result<Arc<dyn RemoteDataControlPort>, TunnelPortError> {
        let shared = self
            .inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if shared.closed {
            return Err(TunnelPortError::new("session_closed", "Host hub closed"));
        }
        if shared.state != HubState::Online || shared.host_id.as_deref() != Some(host_id) {
            return Err(TunnelPortError::new(
                "agent_unavailable",
                "Remote host is offline",
            ));
        }
        Ok(Arc::new(HubDataControlPort {
            generation: shared.generation,
            host_id: host_id.to_owned(),
            hub: Arc::downgrade(&self.inner),
            timeout: self.inner.config.reconnect.default_request_timeout,
        }))
    }

    fn via_of_host(&self, _host_id: &str) -> TunnelVia {
        // SSH and WSL daemon forwards always reach the daemon over a direct loopback transport.
        TunnelVia::Direct
    }

    fn open_data_stream_for_generation(
        &self,
        host_id: &str,
        generation: u64,
        target: TunnelLaneTarget,
        meta: Option<Map<String, Value>>,
        options: OpenStreamOptions,
    ) -> Result<Arc<MuxStreamHandle>, TunnelPortError> {
        let params = self
            .inner
            .data_lane_dial_params(host_id, generation)
            .map_err(|err| err.to_tunnel_port_error())?;
        self.inner
            .data_lane
            .open_stream(params, target, meta, options)
    }

    fn known_host_ids(&self) -> Vec<String> {
        let shared = self
            .inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        shared.host_id.iter().cloned().collect()
    }
}

fn dispatch_rpc(
    inner: &Arc<HubInner>,
    generation: u64,
    method: String,
    params: Value,
    timeout: Duration,
) -> Result<RpcResponse, HubError> {
    dispatch_rpc_with_upload(inner, generation, method, params, None, timeout)
}

fn dispatch_rpc_with_upload(
    inner: &Arc<HubInner>,
    generation: u64,
    method: String,
    params: Value,
    upload: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<RpcResponse, HubError> {
    inner.require_worker_running()?;
    let caller_id = inner.allocate_caller_id()?;
    let timeout_ms = Some(timeout.as_millis().max(1).try_into().unwrap_or(u64::MAX));
    let waiter = Arc::new(RpcWaiter::new());
    if !inner.inbox.push(WorkerInput::Rpc {
        generation,
        caller_id,
        method,
        params,
        timeout_ms,
        upload,
        waiter: Arc::clone(&waiter),
    }) {
        return Err(HubError::Closed);
    }
    waiter.wait().unwrap_or(Err(HubError::Closed))
}

fn dispatch_notify(
    inner: &Arc<HubInner>,
    generation: u64,
    method: String,
    params: Value,
) -> Result<(), HubError> {
    inner.require_worker_running()?;
    let reply = Arc::new(SyncReply::new());
    if !inner.inbox.push(WorkerInput::Notify {
        generation,
        method,
        params,
        reply: Arc::clone(&reply),
    }) {
        return Err(HubError::Closed);
    }
    reply.wait().unwrap_or(Err(HubError::Closed))
}

fn parse_forward_settings(val: &Value) -> RemoteHostForwardSettings {
    let remote = val.get("remote").and_then(Value::as_object);
    RemoteHostForwardSettings {
        allow_user_forwards: remote
            .and_then(|r| r.get("allowUserForwards"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        allow_lan_forwards: remote
            .and_then(|r| r.get("allowLanForwards"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn parse_forwards_status(val: Value) -> Result<UserForwardsStatus, TunnelPortError> {
    let parsed: UserForwardsStatus = serde_json::from_value(val).map_err(|_| {
        TunnelPortError::new("invalid_params", "Host returned malformed forwards status")
    })?;
    Ok(UserForwardsStatus {
        enabled: parsed.enabled,
        active_tunnels: sanitize_active_forwards(&parsed.active_tunnels),
    })
}
