//! Client-side managed loopback port forward manager (`ClientForwardsManager`).
//!
//! Adheres strictly to `src/remote-host/client-tunnels.ts`:
//! - Opens real `127.0.0.1:<localPort>` listeners forwarded over Data Lane `core:forward`;
//! - Preflights target host policy over `core:forward` before binding locally so rejected
//!   policies return `forbidden` without ever binding an orphan local port;
//! - Enforces per-owner concurrency quotas via pre-flight slot reservations, reserved local
//!   port checks, live `can_open` authorization guards, and cooperative in-flight cancellation;
//! - Bridges local TCP sockets to `MuxStreamHandle` with TCP half-close and credit backpressure.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::mux::{CancelToken, LaneTarget, MuxStreamHandle, OpenStreamOptions, StreamEvent};
use super::validate::{
    ActiveUserForwardTunnel, ClientForwardTunnel, LOOPBACK_V4, MAX_USER_FORWARDS_PER_DEVICE,
    PortError, RemoteForwardTunnel, TunnelVia, is_valid_forward_host, is_valid_forward_port,
    now_ms,
};

const READ_BUFFER_BYTES: usize = 32 * 1024;
const WAKE_CONNECT_TIMEOUT: Duration = Duration::from_millis(100);

pub type OpenDataStreamFn = Arc<
    dyn Fn(
            &str,
            LaneTarget,
            Option<Map<String, Value>>,
            OpenStreamOptions,
        ) -> Result<Arc<MuxStreamHandle>, PortError>
        + Send
        + Sync,
>;

pub type LoopbackBindFn = Arc<dyn Fn(u16) -> io::Result<(TcpListener, u16)> + Send + Sync>;

/// Parameters for [`ClientForwardsManager::open`].
#[derive(Clone, Debug)]
pub struct OpenClientTunnelParams {
    pub host_id: String,
    pub remote_host: Option<String>,
    pub remote_port: u16,
    pub local_port: Option<u16>,
}

/// Configuration for [`ClientForwardsManager`].
pub struct ClientForwardsManagerOptions {
    pub open_data_stream: OpenDataStreamFn,
    pub is_blocked_local_port: Option<Arc<dyn Fn(u16) -> bool + Send + Sync>>,
    pub owner_name_of: Option<Arc<dyn Fn(&str) -> String + Send + Sync>>,
    pub via_of_host: Option<Arc<dyn Fn(&str) -> TunnelVia + Send + Sync>>,
    pub can_open: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    pub listen_loopback: Option<LoopbackBindFn>,
    pub max_per_owner: usize,
    pub on_changed: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ClientForwardsManagerOptions {
    pub fn new(open_data_stream: OpenDataStreamFn) -> Self {
        Self {
            open_data_stream,
            is_blocked_local_port: None,
            owner_name_of: None,
            via_of_host: None,
            can_open: None,
            listen_loopback: None,
            max_per_owner: MAX_USER_FORWARDS_PER_DEVICE,
            on_changed: None,
        }
    }
}

/// Default loopback TCP listener binder on `127.0.0.1:<port>`.
pub fn default_bind_loopback(port: u16) -> io::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    let bound = listener.local_addr()?.port();
    Ok((listener, bound))
}

struct PendingClientOpen {
    id: u64,
    owner_id: String,
    global_epoch: u64,
    cancel: CancelToken,
    state: Mutex<PendingOpenState>,
}

struct PendingOpenState {
    cancelled: bool,
    cancel_reason: Option<String>,
}

struct ActiveBridge {
    closed: AtomicBool,
    cancel: CancelToken,
    socket: TcpStream,
    stream: Mutex<Option<Arc<MuxStreamHandle>>>,
}

impl ActiveBridge {
    fn new(socket: TcpStream) -> Self {
        Self {
            closed: AtomicBool::new(false),
            cancel: CancelToken::new(),
            socket,
            stream: Mutex::new(None),
        }
    }

    fn set_stream(&self, stream: Arc<MuxStreamHandle>) {
        let mut slot = self.stream.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(stream);
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn teardown(&self, reason: &str) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cancel.cancel(reason);
        let _ = self.socket.shutdown(Shutdown::Both);
        let stream = self.stream.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(s) = stream {
            s.cancel(Some(PortError::new("unavailable", reason)));
        }
    }
}

struct ManagedClientTunnel {
    id: String,
    owner_id: String,
    host_id: String,
    local_port: u16,
    remote_host: String,
    remote_port: u16,
    created_at: u64,
    via: TunnelVia,
    closed: AtomicBool,
    cancel: CancelToken,
    wake_exited: Mutex<bool>,
    accept_handle: Mutex<Option<JoinHandle<()>>>,
    next_bridge_id: AtomicU64,
    active_bridges: Mutex<HashMap<u64, Arc<ActiveBridge>>>,
}

impl ManagedClientTunnel {
    fn teardown(&self, reason: &str) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.cancel.cancel(reason);

        let bridges: Vec<Arc<ActiveBridge>> = {
            let mut map = self
                .active_bridges
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, b)| b).collect()
        };
        for bridge in bridges {
            bridge.teardown(reason);
        }

        // Wake the blocking `TcpListener::accept` safely while it still holds the listener.
        {
            let exited = self.wake_exited.lock().unwrap_or_else(|e| e.into_inner());
            if !*exited {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.local_port));
                let _ = TcpStream::connect_timeout(&addr, WAKE_CONNECT_TIMEOUT);
            }
        }

        let handle = self
            .accept_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

struct ManagerState {
    tunnels: HashMap<String, Arc<ManagedClientTunnel>>,
    pending_opens: HashMap<String, HashMap<u64, Arc<PendingClientOpen>>>,
    global_epoch: u64,
    disposed: bool,
    dispose_reason: Option<String>,
    next_tunnel_id: u64,
    next_pending_id: u64,
}

struct PendingSlotGuard<'a> {
    manager: &'a ClientForwardsManager,
    pending: Arc<PendingClientOpen>,
    released: bool,
}

impl<'a> PendingSlotGuard<'a> {
    fn release(&mut self) {
        if !self.released {
            self.released = true;
            self.manager.release_pending(&self.pending);
        }
    }
}

impl Drop for PendingSlotGuard<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

/// Manages local `127.0.0.1` loopback TCP listeners bridged over Data Lane `core:forward`.
pub struct ClientForwardsManager {
    options: ClientForwardsManagerOptions,
    state: Mutex<ManagerState>,
}

impl ClientForwardsManager {
    pub fn new(options: ClientForwardsManagerOptions) -> Self {
        Self {
            options,
            state: Mutex::new(ManagerState {
                tunnels: HashMap::new(),
                pending_opens: HashMap::new(),
                global_epoch: 0,
                disposed: false,
                dispose_reason: None,
                next_tunnel_id: 1,
                next_pending_id: 1,
            }),
        }
    }

    /// Opens a managed local loopback listener forwarded to `params.remote_port` on `params.host_id`.
    /// Preflights `core:forward` before binding locally so policy denials never leave an orphan port.
    pub fn open(
        &self,
        owner_id: &str,
        params: OpenClientTunnelParams,
    ) -> Result<RemoteForwardTunnel, PortError> {
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.disposed {
                return Err(PortError::new(
                    "unavailable",
                    state
                        .dispose_reason
                        .clone()
                        .unwrap_or_else(|| "Client forwards manager is closed".to_string()),
                ));
            }
        }

        if params.host_id.is_empty() {
            return Err(PortError::new("invalid_params", "hostId must be non-empty"));
        }
        let remote_host = match params.remote_host.as_deref().map(str::trim) {
            Some(h) if !h.is_empty() => h.to_string(),
            _ => LOOPBACK_V4.to_string(),
        };
        if !is_valid_forward_host(&remote_host) {
            return Err(PortError::new(
                "invalid_params",
                "remoteHost must be a valid loopback or LAN host address",
            ));
        }
        if !is_valid_forward_port(params.remote_port) {
            return Err(PortError::new(
                "invalid_params",
                "remotePort must be an integer between 1 and 65535",
            ));
        }
        let requested_local_port = params.local_port.unwrap_or(0);
        if requested_local_port != 0 {
            if !is_valid_forward_port(requested_local_port) {
                return Err(PortError::new(
                    "invalid_params",
                    "localPort must be 0 or an integer between 1 and 65535",
                ));
            }
            if let Some(is_blocked) = &self.options.is_blocked_local_port
                && is_blocked(requested_local_port)
            {
                return Err(PortError::new(
                    "forbidden",
                    format!("Local port {requested_local_port} is reserved by Oinas"),
                ));
            }
        }
        if let Some(can_open) = &self.options.can_open
            && !can_open(owner_id)
        {
            return Err(PortError::new(
                "forbidden",
                format!("Owner {owner_id} is not allowed to open forward tunnels"),
            ));
        }

        // Reserve a per-owner slot atomically before preflight/bind so concurrent opens cannot
        // exceed `max_per_owner` and close_by_owner/close_all/dispose can cancel in-flight opens.
        let pending = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.disposed {
                return Err(PortError::new(
                    "unavailable",
                    state
                        .dispose_reason
                        .clone()
                        .unwrap_or_else(|| "Client forwards manager is closed".to_string()),
                ));
            }
            let owned = count_owned_tunnels(&state.tunnels, owner_id);
            let pending_count = state.pending_opens.get(owner_id).map_or(0, HashMap::len);
            if owned + pending_count >= self.options.max_per_owner {
                return Err(PortError::new(
                    "busy",
                    format!(
                        "Owner {owner_id} reached maximum concurrent tunnels ({})",
                        self.options.max_per_owner
                    ),
                ));
            }
            let pid = state.next_pending_id;
            state.next_pending_id += 1;
            let entry = Arc::new(PendingClientOpen {
                id: pid,
                owner_id: owner_id.to_string(),
                global_epoch: state.global_epoch,
                cancel: CancelToken::new(),
                state: Mutex::new(PendingOpenState {
                    cancelled: false,
                    cancel_reason: None,
                }),
            });
            state
                .pending_opens
                .entry(owner_id.to_string())
                .or_default()
                .insert(pid, Arc::clone(&entry));
            entry
        };

        let mut pending_guard = PendingSlotGuard {
            manager: self,
            pending: Arc::clone(&pending),
            released: false,
        };

        // 1. Preflight `core:forward` policy on the target host before binding any local port.
        let mut meta = Map::new();
        meta.insert("host".to_string(), Value::String(remote_host.clone()));
        meta.insert("port".to_string(), json!(params.remote_port));

        let probe_stream = match (self.options.open_data_stream)(
            &params.host_id,
            LaneTarget::core_forward(),
            Some(meta),
            OpenStreamOptions {
                cancel: Some(pending.cancel.clone()),
                ..Default::default()
            },
        ) {
            Ok(stream) => stream,
            Err(err) => {
                if let Some(cancel_err) = self.cancellation_error(&pending) {
                    return Err(cancel_err);
                }
                return Err(err);
            }
        };
        // Release the preflight stream immediately so it does not hold a target host slot.
        probe_stream.cancel(Some(PortError::new(
            "unavailable",
            "Forward policy preflight complete",
        )));

        if let Some(cancel_err) = self.cancellation_error(&pending) {
            return Err(cancel_err);
        }

        // 2. Bind local loopback TCP listener on `127.0.0.1:<requested_local_port>`.
        let bind_res = match &self.options.listen_loopback {
            Some(custom) => custom(requested_local_port),
            None => default_bind_loopback(requested_local_port),
        };
        let (listener, bound_port) = match bind_res {
            Ok(pair) => pair,
            Err(err) => {
                if let Some(cancel_err) = self.cancellation_error(&pending) {
                    return Err(cancel_err);
                }
                return Err(map_bind_io_error(err));
            }
        };

        if let Some(cancel_err) = self.cancellation_error(&pending) {
            drop(listener);
            return Err(cancel_err);
        }

        let created_at = now_ms();
        let via = self
            .options
            .via_of_host
            .as_ref()
            .map_or(TunnelVia::Relay, |f| f(&params.host_id));

        // 3. Final atomic check and registration under the state lock.
        let managed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cancel_err) = self.cancellation_error_locked(&state, &pending) {
                drop(listener);
                return Err(cancel_err);
            }
            if count_owned_tunnels(&state.tunnels, owner_id) >= self.options.max_per_owner {
                drop(listener);
                return Err(PortError::new(
                    "busy",
                    format!(
                        "Owner {owner_id} reached maximum concurrent tunnels ({})",
                        self.options.max_per_owner
                    ),
                ));
            }
            let tid = state.next_tunnel_id;
            state.next_tunnel_id += 1;
            let id = format!("cfwd-{tid}");
            let tunnel = Arc::new(ManagedClientTunnel {
                id: id.clone(),
                owner_id: owner_id.to_string(),
                host_id: params.host_id.clone(),
                local_port: bound_port,
                remote_host,
                remote_port: params.remote_port,
                created_at,
                via,
                closed: AtomicBool::new(false),
                cancel: CancelToken::new(),
                wake_exited: Mutex::new(false),
                accept_handle: Mutex::new(None),
                next_bridge_id: AtomicU64::new(1),
                active_bridges: Mutex::new(HashMap::new()),
            });

            // Start accept thread before publishing so any teardown can safely wake & join it.
            let accept_tunnel = Arc::clone(&tunnel);
            let open_stream = Arc::clone(&self.options.open_data_stream);
            let handle = thread::Builder::new()
                .name(format!("oinas-tunnel-{id}"))
                .spawn(move || run_accept_loop(listener, accept_tunnel, open_stream))
                .map_err(|err| {
                    PortError::new(
                        "unavailable",
                        format!("Failed to spawn tunnel listener: {err}"),
                    )
                })?;
            *tunnel
                .accept_handle
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(handle);

            state.tunnels.insert(id, Arc::clone(&tunnel));
            tunnel
        };

        pending_guard.release();
        self.notify_changed();

        Ok(to_public_tunnel(&managed))
    }

    /// Closes a tunnel owned by `owner_id`; rejects cross-owner attempts with `forbidden`.
    pub fn close(&self, owner_id: &str, tunnel_id: &str) -> Result<(), PortError> {
        let tunnel = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(existing) = state.tunnels.get(tunnel_id) else {
                return Err(PortError::new(
                    "not_found",
                    format!("Forward tunnel \"{tunnel_id}\" was not found"),
                ));
            };
            if existing.owner_id != owner_id {
                return Err(PortError::new(
                    "forbidden",
                    format!("Forward tunnel \"{tunnel_id}\" does not belong to owner {owner_id}"),
                ));
            }
            state.tunnels.remove(tunnel_id)
        };
        if let Some(t) = tunnel {
            t.teardown("Client tunnel closed");
            self.notify_changed();
        }
        Ok(())
    }

    /// Returns active tunnels owned by `owner_id`, sorted by `(created_at, local_port)`.
    pub fn list(&self, owner_id: &str) -> Vec<RemoteForwardTunnel> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<RemoteForwardTunnel> = state
            .tunnels
            .values()
            .filter(|t| t.owner_id == owner_id && !t.closed.load(Ordering::Acquire))
            .map(|t| to_public_tunnel(t))
            .collect();
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.local_port.cmp(&b.local_port))
        });
        out
    }

    /// Cancels in-flight opens and closes all active tunnels owned by `owner_id`.
    pub fn close_by_owner(&self, owner_id: &str, reason: &str) -> usize {
        let (pending_snapshot, tunnels_to_close) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pending_snapshot: Vec<Arc<PendingClientOpen>> = state
                .pending_opens
                .remove(owner_id)
                .map(|m| m.into_values().collect())
                .unwrap_or_default();
            let ids: Vec<String> = state
                .tunnels
                .iter()
                .filter(|(_, t)| t.owner_id == owner_id)
                .map(|(id, _)| id.clone())
                .collect();
            let tunnels_to_close: Vec<Arc<ManagedClientTunnel>> = ids
                .into_iter()
                .filter_map(|id| state.tunnels.remove(&id))
                .collect();
            (pending_snapshot, tunnels_to_close)
        };

        for pending in pending_snapshot {
            {
                let mut pstate = pending.state.lock().unwrap_or_else(|e| e.into_inner());
                pstate.cancelled = true;
                pstate.cancel_reason = Some(reason.to_string());
            }
            pending.cancel.cancel(reason);
        }

        let closed_count = tunnels_to_close.len();
        for tunnel in tunnels_to_close {
            tunnel.teardown(reason);
        }
        if closed_count > 0 {
            self.notify_changed();
        }
        closed_count
    }

    /// Cancels all in-flight opens and closes every active client tunnel.
    pub fn close_all(&self, reason: &str) -> usize {
        let (pending_snapshot, tunnels_to_close) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.global_epoch += 1;
            let mut pending_snapshot = Vec::new();
            for (_, map) in state.pending_opens.drain() {
                pending_snapshot.extend(map.into_values());
            }
            let tunnels_to_close: Vec<Arc<ManagedClientTunnel>> =
                state.tunnels.drain().map(|(_, t)| t).collect();
            (pending_snapshot, tunnels_to_close)
        };

        for pending in pending_snapshot {
            {
                let mut pstate = pending.state.lock().unwrap_or_else(|e| e.into_inner());
                pstate.cancelled = true;
                pstate.cancel_reason = Some(reason.to_string());
            }
            pending.cancel.cancel(reason);
        }

        let count = tunnels_to_close.len();
        for tunnel in tunnels_to_close {
            tunnel.teardown(reason);
        }
        if count > 0 {
            self.notify_changed();
        }
        count
    }

    /// Permanently closes all active and in-flight tunnels and rejects future opens.
    pub fn dispose(&self, reason: &str) -> usize {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.disposed = true;
            state.dispose_reason = Some(reason.to_string());
        }
        self.close_all(reason)
    }

    /// Returns owner IDs with at least one in-flight `open()` call.
    pub fn list_pending_owner_ids(&self) -> HashSet<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pending_opens.keys().cloned().collect()
    }

    /// Projects active client tunnels into the shared `ActiveUserForwardTunnel` view format.
    pub fn list_active_as_user_forwards(&self) -> Vec<ActiveUserForwardTunnel> {
        let snapshot: Vec<Arc<ManagedClientTunnel>> = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .tunnels
                .values()
                .filter(|t| !t.closed.load(Ordering::Acquire))
                .cloned()
                .collect()
        };
        let mut out: Vec<ActiveUserForwardTunnel> = snapshot
            .into_iter()
            .map(|t| {
                let device_name = self
                    .options
                    .owner_name_of
                    .as_ref()
                    .map_or_else(|| t.owner_id.clone(), |f| f(&t.owner_id));
                ActiveUserForwardTunnel {
                    id: t.id.clone(),
                    device_id: format!("client:{}", t.owner_id),
                    device_name,
                    host: LOOPBACK_V4.to_string(),
                    port: t.local_port,
                    via: t.via,
                    opened_at: t.created_at,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            a.opened_at
                .cmp(&b.opened_at)
                .then_with(|| a.port.cmp(&b.port))
        });
        out
    }

    /// Returns whether any open tunnel currently targets `host_id`.
    pub fn has_active_for_host(&self, host_id: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .tunnels
            .values()
            .any(|t| !t.closed.load(Ordering::Acquire) && t.host_id == host_id)
    }

    /// Returns client-facing tunnel records (including `remote_host` and `via`) for desktop UI.
    pub fn list_client_tunnels(
        &self,
        owner_id: &str,
        host_id: Option<&str>,
    ) -> Vec<ClientForwardTunnel> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<ClientForwardTunnel> = state
            .tunnels
            .values()
            .filter(|t| {
                t.owner_id == owner_id
                    && !t.closed.load(Ordering::Acquire)
                    && host_id.is_none_or(|h| t.host_id == h)
            })
            .map(|t| ClientForwardTunnel {
                id: t.id.clone(),
                host_id: t.host_id.clone(),
                local_host: LOOPBACK_V4.to_string(),
                local_port: t.local_port,
                remote_host: t.remote_host.clone(),
                remote_port: t.remote_port,
                via: t.via,
                created_at: t.created_at,
            })
            .collect();
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.local_port.cmp(&b.local_port))
        });
        out
    }

    fn release_pending(&self, pending: &PendingClientOpen) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entries) = state.pending_opens.get_mut(&pending.owner_id) {
            entries.remove(&pending.id);
            if entries.is_empty() {
                state.pending_opens.remove(&pending.owner_id);
            }
        }
    }

    fn cancellation_error(&self, pending: &PendingClientOpen) -> Option<PortError> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.cancellation_error_locked(&state, pending)
    }

    fn cancellation_error_locked(
        &self,
        state: &ManagerState,
        pending: &PendingClientOpen,
    ) -> Option<PortError> {
        let (cancelled, cancel_reason) = {
            let pstate = pending.state.lock().unwrap_or_else(|e| e.into_inner());
            (pstate.cancelled, pstate.cancel_reason.clone())
        };
        let can_open_ok = self
            .options
            .can_open
            .as_ref()
            .is_none_or(|f| f(&pending.owner_id));
        if cancelled || pending.global_epoch != state.global_epoch {
            let code = if !can_open_ok {
                "forbidden"
            } else {
                "unavailable"
            };
            return Some(PortError::new(
                code,
                cancel_reason
                    .unwrap_or_else(|| "Client forward tunnel open was cancelled".to_string()),
            ));
        }
        if state.disposed {
            return Some(PortError::new(
                "unavailable",
                state
                    .dispose_reason
                    .clone()
                    .unwrap_or_else(|| "Client forwards manager is closed".to_string()),
            ));
        }
        if !can_open_ok {
            return Some(PortError::new(
                "forbidden",
                format!(
                    "Owner {} is not allowed to open forward tunnels",
                    pending.owner_id
                ),
            ));
        }
        None
    }

    fn notify_changed(&self) {
        if let Some(cb) = &self.options.on_changed {
            cb();
        }
    }
}

impl Drop for ClientForwardsManager {
    fn drop(&mut self) {
        self.dispose("Client forwards manager dropped");
    }
}

fn count_owned_tunnels(
    tunnels: &HashMap<String, Arc<ManagedClientTunnel>>,
    owner_id: &str,
) -> usize {
    tunnels
        .values()
        .filter(|t| t.owner_id == owner_id && !t.closed.load(Ordering::Acquire))
        .count()
}

fn to_public_tunnel(tunnel: &ManagedClientTunnel) -> RemoteForwardTunnel {
    RemoteForwardTunnel {
        id: tunnel.id.clone(),
        host_id: tunnel.host_id.clone(),
        local_host: LOOPBACK_V4.to_string(),
        local_port: tunnel.local_port,
        remote_port: tunnel.remote_port,
        created_at: tunnel.created_at,
    }
}

fn map_bind_io_error(err: io::Error) -> PortError {
    match err.kind() {
        io::ErrorKind::AddrInUse => PortError::new("unavailable", format!("EADDRINUSE: {err}")),
        io::ErrorKind::PermissionDenied => PortError::new("forbidden", format!("EACCES: {err}")),
        _ => PortError::new("unavailable", format!("Loopback bind failed: {err}")),
    }
}

fn run_accept_loop(
    listener: TcpListener,
    tunnel: Arc<ManagedClientTunnel>,
    open_data_stream: OpenDataStreamFn,
) {
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                if tunnel.closed.load(Ordering::Acquire) {
                    drop(socket);
                    break;
                }
                let tunnel_ref = Arc::clone(&tunnel);
                let open_fn = Arc::clone(&open_data_stream);
                let _ = thread::Builder::new()
                    .name(format!("oinas-conn-{}", tunnel.id))
                    .spawn(move || handle_accepted_socket(socket, tunnel_ref, open_fn));
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    // Hold `wake_exited` while dropping `listener` so teardown never dials a released port.
    let mut exited = tunnel.wake_exited.lock().unwrap_or_else(|e| e.into_inner());
    *exited = true;
    drop(listener);
}

fn handle_accepted_socket(
    socket: TcpStream,
    tunnel: Arc<ManagedClientTunnel>,
    open_data_stream: OpenDataStreamFn,
) {
    if tunnel.closed.load(Ordering::Acquire) {
        drop(socket);
        return;
    }
    let Ok(socket_for_bridge) = socket.try_clone() else {
        return;
    };
    let bridge = Arc::new(ActiveBridge::new(socket_for_bridge));
    let bridge_id = tunnel.next_bridge_id.fetch_add(1, Ordering::Relaxed);
    {
        let mut map = tunnel
            .active_bridges
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if tunnel.closed.load(Ordering::Acquire) {
            return;
        }
        map.insert(bridge_id, Arc::clone(&bridge));
    }

    // Link tunnel cancellation directly into this bridge so closing the tunnel aborts in-flight
    // `open_data_stream` and active socket I/O immediately.
    let bridge_on_tunnel_cancel = Arc::clone(&bridge);
    let _tunnel_cancel_guard = tunnel.cancel.on_cancel(move || {
        bridge_on_tunnel_cancel.teardown("Client tunnel closed");
    });

    let mut meta = Map::new();
    meta.insert(
        "host".to_string(),
        Value::String(tunnel.remote_host.clone()),
    );
    meta.insert("port".to_string(), json!(tunnel.remote_port));

    let stream = match open_data_stream(
        &tunnel.host_id,
        LaneTarget::core_forward(),
        Some(meta),
        OpenStreamOptions {
            cancel: Some(bridge.cancel.clone()),
            ..Default::default()
        },
    ) {
        Ok(s) => s,
        Err(_) => {
            bridge.teardown("Failed to open remote forward stream");
            remove_bridge(&tunnel, bridge_id);
            return;
        }
    };

    if tunnel.closed.load(Ordering::Acquire) || bridge.is_closed() {
        stream.cancel(Some(PortError::new("unavailable", "Tunnel closed")));
        bridge.teardown("Tunnel closed");
        remove_bridge(&tunnel, bridge_id);
        return;
    }

    bridge.set_stream(Arc::clone(&stream));
    bridge_socket_to_mux(socket, stream, &bridge);
    remove_bridge(&tunnel, bridge_id);
}

fn remove_bridge(tunnel: &ManagedClientTunnel, bridge_id: u64) {
    let mut map = tunnel
        .active_bridges
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    map.remove(&bridge_id);
}

/// Bridges a local `TcpStream` to a remote `core:forward` `MuxStreamHandle` with
/// TCP half-close and exact credit-based backpressure in both directions.
fn bridge_socket_to_mux(
    mut socket_read: TcpStream,
    stream: Arc<MuxStreamHandle>,
    bridge: &Arc<ActiveBridge>,
) {
    let _ = socket_read.set_nodelay(true);
    let Ok(mut socket_write) = socket_read.try_clone() else {
        bridge.teardown("Failed to clone local tunnel socket");
        return;
    };

    let socket_ended = Arc::new(AtomicBool::new(false));
    let stream_ended = Arc::new(AtomicBool::new(false));

    // Remote MuxStream -> local TCP socket.
    let writer_stream = Arc::clone(&stream);
    let writer_bridge = Arc::clone(bridge);
    let writer_stream_ended = Arc::clone(&stream_ended);
    let writer_socket_ended = Arc::clone(&socket_ended);
    let writer_handle = thread::spawn(move || {
        loop {
            match writer_stream.recv_next(None, Some(&writer_bridge.cancel)) {
                Ok(StreamEvent::Data(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    if socket_write.write_all(&chunk).is_err() {
                        writer_bridge.teardown("Local tunnel socket is no longer writable");
                        break;
                    }
                    // Only return flow-control credit after the local TCP socket accepts the chunk.
                    writer_stream.consume(chunk.len());
                }
                Ok(StreamEvent::End) => {
                    writer_stream_ended.store(true, Ordering::Release);
                    let _ = socket_write.shutdown(Shutdown::Write);
                    break;
                }
                Ok(StreamEvent::Closed(err)) => {
                    let clean_both = err.is_none()
                        && writer_stream_ended.load(Ordering::Acquire)
                        && writer_socket_ended.load(Ordering::Acquire);
                    if !clean_both {
                        writer_bridge.teardown("Remote forward stream closed");
                    }
                    break;
                }
                Err(_) => {
                    writer_bridge.teardown("Remote forward stream cancelled");
                    break;
                }
            }
        }
    });

    // Local TCP socket -> remote MuxStream.
    let mut buf = vec![0u8; READ_BUFFER_BYTES];
    loop {
        match socket_read.read(&mut buf) {
            Ok(0) => {
                socket_ended.store(true, Ordering::Release);
                if stream.end().is_err() {
                    bridge.teardown("Failed to send stream.end");
                }
                break;
            }
            Ok(n) => {
                if stream.write(&buf[..n], Some(&bridge.cancel)).is_err() {
                    bridge.teardown("Remote forward stream write failed");
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if !(stream_ended.load(Ordering::Acquire) && socket_ended.load(Ordering::Acquire)) {
                    bridge.teardown("Local tunnel socket closed unexpectedly");
                }
                break;
            }
        }
    }

    let _ = writer_handle.join();
    if !(stream_ended.load(Ordering::Acquire) && socket_ended.load(Ordering::Acquire)) {
        bridge.teardown("Client tunnel closed");
    }
}
