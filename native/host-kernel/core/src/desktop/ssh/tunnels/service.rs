//! Cross-host client port tunnels & loopback port discovery service (`LiveRemoteTunnelsService`
//! and desktop-local `TunnelsService`).
//!
//! Adheres strictly to:
//! - `native/desktop/preview/live-remote-tunnels.ts`
//! - `src/remote-host/user-forwards.ts` (`discoverRemoteLoopbackPorts`)

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::client::{
    ClientForwardsManager, ClientForwardsManagerOptions, LoopbackBindFn, OpenClientTunnelParams,
    OpenDataStreamFn,
};
use super::mux::{CancelToken, LaneTarget, MuxStreamHandle, OpenStreamOptions, StreamEvent};
use super::validate::{
    ActiveUserForwardTunnel, ClientForwardTunnel, DiscoveredLoopbackPort, LOOPBACK_V4,
    MAX_HOST_ID_CHARS, MAX_TARGET_CHARS, MAX_TUNNEL_ID_CHARS, PortError, TunnelVia,
    is_loopback_forward_host, is_valid_forward_port, map_tunnel_error_code,
    parse_custom_forward_target, parse_discovered_loopback_ports, parse_generation, parse_json_u64,
    parse_strict_id, sanitize_active_forwards, sanitize_ports,
};

/// Maximum `core:ports` JSON response payload bytes (`MAX_PORTS_RESPONSE_BYTES`).
pub const MAX_PORTS_RESPONSE_BYTES: usize = 256 * 1024;
/// Default timeout for reading `core:ports` response (`DEFAULT_PORTS_READ_TIMEOUT_MS`).
pub const DEFAULT_PORTS_READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Host capabilities snapshot returned by `RemoteDataControlPort::info`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHostInfo {
    pub remote_data_control: bool,
}

/// Host-side forwarding settings returned by `RemoteDataControlPort::settings_get` / `settings_update`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHostForwardSettings {
    pub allow_user_forwards: bool,
    pub allow_lan_forwards: bool,
}

/// Host-side active forward status returned by `forwards.status` / `forwards.disconnectAll`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserForwardsStatus {
    pub enabled: bool,
    pub active_tunnels: Vec<ActiveUserForwardTunnel>,
}

/// Wire snapshot returned by `status`, `refreshPorts`, `setToggle`, `disconnectAll`,
/// and embedded in `openTunnel` / `closeTunnel` responses (`WireHostTunnelsSnapshot`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireHostTunnelsSnapshot {
    pub host_id: String,
    pub generation: u64,
    pub remote_data_control: bool,
    pub allow_user_forwards: bool,
    pub allow_lan_forwards: bool,
    pub active_forwards: Vec<ActiveUserForwardTunnel>,
    pub ports: Vec<DiscoveredLoopbackPort>,
    pub client_tunnels: Vec<ClientForwardTunnel>,
}

/// Lifecycle notifications from the broker-owned `RemoteHub`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteHubEvent {
    Closed { host_id: String },
    Resync { host_id: String },
    Changed,
}

/// Generation-scoped host-admin RPC port exposed by the broker's `RemoteHub`.
pub trait RemoteDataControlPort: Send + Sync {
    fn generation(&self) -> u64;
    fn info(&self) -> Result<RemoteHostInfo, PortError>;
    fn settings_get(&self) -> Result<RemoteHostForwardSettings, PortError>;
    fn settings_update(&self, patch: &Value) -> Result<RemoteHostForwardSettings, PortError>;
    fn forwards_status(&self) -> Result<UserForwardsStatus, PortError>;
    fn disconnect_all_forwards(&self) -> Result<UserForwardsStatus, PortError>;
    fn list_host_ports(&self) -> Result<Vec<DiscoveredLoopbackPort>, PortError>;
}

/// Hub contract implemented by the desktop broker owning the `RemoteHub` transport.
pub trait RemoteTunnelsHub: Send + Sync + 'static {
    fn settings_generation(&self, host_id: &str) -> Option<u64>;
    fn data_control_port(&self, host_id: &str)
    -> Result<Arc<dyn RemoteDataControlPort>, PortError>;
    fn via_of_host(&self, host_id: &str) -> TunnelVia;
    fn open_data_stream_for_generation(
        &self,
        host_id: &str,
        generation: u64,
        target: LaneTarget,
        meta: Option<Map<String, Value>>,
        options: OpenStreamOptions,
    ) -> Result<Arc<MuxStreamHandle>, PortError>;
    fn known_host_ids(&self) -> Vec<String> {
        Vec::new()
    }
}

pub type DiscoverPortsFn =
    Arc<dyn Fn(&str, u64) -> Result<Vec<DiscoveredLoopbackPort>, PortError> + Send + Sync>;

/// Optional overrides for [`LiveRemoteTunnelsService`] (e.g. reserved local ports and test hooks).
#[derive(Default)]
pub struct LiveRemoteTunnelsOptions {
    pub listen_loopback: Option<LoopbackBindFn>,
    pub is_blocked_local_port: Option<Arc<dyn Fn(u16) -> bool + Send + Sync>>,
    pub discover_ports: Option<DiscoverPortsFn>,
    pub on_changed: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Discovers remote loopback listening ports over Data Lane `core:ports`,
/// matching `discoverRemoteLoopbackPorts` in `src/remote-host/user-forwards.ts`.
pub fn discover_remote_loopback_ports(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    timeout: Option<Duration>,
    cancel: Option<CancelToken>,
) -> Result<Vec<DiscoveredLoopbackPort>, PortError> {
    let read_timeout = timeout.unwrap_or(DEFAULT_PORTS_READ_TIMEOUT);
    let stream = hub.open_data_stream_for_generation(
        host_id,
        generation,
        LaneTarget::core_ports(),
        None,
        OpenStreamOptions {
            timeout: Some(read_timeout),
            cancel: cancel.clone(),
            ..Default::default()
        },
    )?;

    let res = read_ports_stream(&stream, read_timeout, cancel.as_ref());
    if res.is_err() && !stream.is_closed() {
        stream.cancel(None);
    }
    res
}

fn read_ports_stream(
    stream: &Arc<MuxStreamHandle>,
    timeout: Duration,
    cancel: Option<&CancelToken>,
) -> Result<Vec<DiscoveredLoopbackPort>, PortError> {
    if let Some(token) = cancel
        && token.is_cancelled()
    {
        stream.cancel(Some(PortError::new(
            "unavailable",
            "Port discovery aborted",
        )));
        return Err(PortError::new("unavailable", "Port discovery aborted"));
    }

    stream.end()?;

    let deadline = Instant::now() + timeout;
    let mut payload = Vec::new();

    loop {
        let now = Instant::now();
        if now >= deadline {
            stream.cancel(Some(PortError::new(
                "timeout",
                "Timed out reading loopback ports response",
            )));
            return Err(PortError::new(
                "timeout",
                "Timed out reading loopback ports response",
            ));
        }
        match stream.recv_next(Some(deadline - now), cancel) {
            Ok(StreamEvent::Data(chunk)) => {
                if payload
                    .len()
                    .checked_add(chunk.len())
                    .is_none_or(|n| n > MAX_PORTS_RESPONSE_BYTES)
                {
                    stream.cancel(Some(PortError::new(
                        "invalid_params",
                        "Port list payload too large",
                    )));
                    return Err(PortError::new(
                        "invalid_params",
                        "Port list payload exceeded maximum size",
                    ));
                }
                payload.extend_from_slice(&chunk);
                stream.consume(chunk.len());
            }
            Ok(StreamEvent::End) => break,
            Ok(StreamEvent::Closed(err)) => {
                return Err(err.unwrap_or_else(|| {
                    PortError::new("unavailable", "Port discovery stream closed before EOF")
                }));
            }
            Err(err) => {
                stream.cancel(Some(err.clone()));
                return Err(err);
            }
        }
    }

    let text = std::str::from_utf8(&payload).map_err(|_| {
        PortError::new(
            "invalid_params",
            "Host returned invalid JSON for loopback ports",
        )
    })?;
    let parsed_json: Value = serde_json::from_str(text).map_err(|_| {
        PortError::new(
            "invalid_params",
            "Host returned invalid JSON for loopback ports",
        )
    })?;
    parse_discovered_loopback_ports(&parsed_json).ok_or_else(|| {
        PortError::new(
            "invalid_params",
            "Host returned malformed loopback port list",
        )
    })
}

/// Manages generation-fenced cross-host tunnels and loopback port discovery over [`RemoteTunnelsHub`].
pub struct LiveRemoteTunnelsService {
    hub: Arc<dyn RemoteTunnelsHub>,
    manager: ClientForwardsManager,
    tunnel_generation: Arc<Mutex<HashMap<String, u64>>>,
    discover_ports: Option<DiscoverPortsFn>,
    closed: AtomicBool,
}

impl LiveRemoteTunnelsService {
    pub fn new(hub: Arc<dyn RemoteTunnelsHub>, options: LiveRemoteTunnelsOptions) -> Self {
        let tunnel_generation: Arc<Mutex<HashMap<String, u64>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let gen_for_open = Arc::clone(&tunnel_generation);
        let hub_for_open = Arc::clone(&hub);
        let open_data_stream: OpenDataStreamFn = Arc::new(move |host_id, target, meta, opts| {
            let expected_gen = {
                let map = gen_for_open.lock().unwrap_or_else(|e| e.into_inner());
                map.get(host_id).copied()
            };
            let Some(expected_gen) = expected_gen else {
                return Err(PortError::new(
                    "session_closed",
                    "Host tunnel session closed",
                ));
            };
            hub_for_open.open_data_stream_for_generation(host_id, expected_gen, target, meta, opts)
        });

        let hub_for_via = Arc::clone(&hub);
        let mut manager_opts = ClientForwardsManagerOptions::new(open_data_stream);
        manager_opts.via_of_host = Some(Arc::new(move |host_id| hub_for_via.via_of_host(host_id)));
        manager_opts.is_blocked_local_port = options.is_blocked_local_port;
        manager_opts.listen_loopback = options.listen_loopback;
        manager_opts.on_changed = options.on_changed;

        Self {
            hub,
            manager: ClientForwardsManager::new(manager_opts),
            tunnel_generation,
            discover_ports: options.discover_ports,
            closed: AtomicBool::new(false),
        }
    }

    /// Processes a `RemoteHub` disconnect/resync event, closing local tunnels for that host.
    pub fn on_hub_event(&self, event: &RemoteHubEvent) {
        match event {
            RemoteHubEvent::Closed { host_id } | RemoteHubEvent::Resync { host_id } => {
                self.close_host(host_id);
            }
            RemoteHubEvent::Changed => {}
        }
    }

    /// Lists active built-in client tunnels currently open for `host_id` (or all hosts if `None`).
    pub fn list_client_tunnels(&self, host_id: Option<&str>) -> Vec<ClientForwardTunnel> {
        if self.closed.load(Ordering::Acquire) {
            return Vec::new();
        }
        if let Some(hid) = host_id {
            return self.manager.list_client_tunnels(hid, Some(hid));
        }
        let tracked: Vec<String> = {
            let map = self
                .tunnel_generation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.keys().cloned().collect()
        };
        let mut out = Vec::new();
        for hid in tracked {
            out.extend(self.manager.list_client_tunnels(&hid, Some(&hid)));
        }
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.local_port.cmp(&b.local_port))
        });
        out
    }

    /// Cancels in-flight opens and closes every local built-in client tunnel targeting `host_id`.
    pub fn close_host(&self, host_id: &str) {
        {
            let mut map = self
                .tunnel_generation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.remove(host_id);
        }
        self.manager
            .close_by_owner(host_id, "Remote host connection reset");
    }

    /// Permanently closes all local tunnels and rejects subsequent requests with `session_closed`.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut map = self
                .tunnel_generation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.clear();
        }
        self.manager.dispose("Desktop remote tunnels closed");
    }

    /// Handles a `hostTunnels` / `tunnels` desktop wire request with generation and policy guards.
    pub fn handle(
        &self,
        data: &Value,
        shown_host_ids: Option<&HashSet<String>>,
    ) -> Result<Value, &'static str> {
        let body = data.as_object().ok_or("invalid_request")?;
        if let Some(action) = body.get("action")
            && !matches!(action.as_str(), Some("hostTunnels" | "tunnels"))
        {
            return Err("invalid_request");
        }
        let host_id = parse_strict_id(body.get("hostId"), MAX_HOST_ID_CHARS)?;
        let generation = parse_generation(body.get("generation"))?;
        if let Some(shown) = shown_host_ids
            && !shown.contains(&host_id)
        {
            return Err("operation_restricted");
        }
        let op = body
            .get("op")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if !matches!(
            op,
            "status"
                | "refreshPorts"
                | "openTunnel"
                | "closeTunnel"
                | "setToggle"
                | "disconnectAll"
        ) {
            return Err("invalid_request");
        }

        let port = self.assert_generation(&host_id, generation)?;
        match op {
            "status" | "refreshPorts" => {
                check_allowed_keys(body, &["action", "hostId", "generation", "op"])?;
                let snapshot =
                    self.build_snapshot(&*port, &host_id, generation, None, None, None)?;
                serde_json::to_value(snapshot).map_err(|_| "request_failed")
            }
            "openTunnel" => {
                check_allowed_keys(
                    body,
                    &[
                        "action",
                        "hostId",
                        "generation",
                        "op",
                        "target",
                        "remotePort",
                        "remoteHost",
                        "localPort",
                    ],
                )?;
                let info = port.info().map_err(|e| map_tunnel_error_code(&e))?;
                let part = port.settings_get().map_err(|e| map_tunnel_error_code(&e))?;
                self.assert_generation(&host_id, generation)?;

                let allow_user_forwards = part.allow_user_forwards;
                let allow_lan_forwards = allow_user_forwards && part.allow_lan_forwards;
                if !allow_user_forwards {
                    return Err("operation_restricted");
                }

                let (remote_host, remote_port) =
                    parse_open_tunnel_target(body, allow_lan_forwards)?;

                let local_port = match body.get("localPort") {
                    None => None,
                    Some(v) => {
                        let p = parse_json_u64(Some(v)).ok_or("invalid_request")?;
                        if p > 65_535 {
                            return Err("invalid_request");
                        }
                        Some(p as u16)
                    }
                };

                let prev_gen = {
                    let map = self
                        .tunnel_generation
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    map.get(&host_id).copied()
                };
                if prev_gen.is_some_and(|g| g != generation) {
                    self.close_host(&host_id);
                }
                {
                    let mut map = self
                        .tunnel_generation
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    map.insert(host_id.clone(), generation);
                }

                let opened_raw = match self.manager.open(
                    &host_id,
                    OpenClientTunnelParams {
                        host_id: host_id.clone(),
                        remote_host: remote_host.clone(),
                        remote_port,
                        local_port,
                    },
                ) {
                    Ok(t) => t,
                    Err(open_err) => {
                        self.prune_host_generation_if_idle(&host_id);
                        self.assert_generation(&host_id, generation)?;
                        return Err(map_tunnel_error_code(&open_err));
                    }
                };

                // Re-verify generation after preflight + bind; tear down immediately if stale.
                let gen_check = self.assert_generation(&host_id, generation).and_then(|_| {
                    let tracked = self
                        .tunnel_generation
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&host_id)
                        .copied();
                    if tracked != Some(generation) {
                        Err("session_closed")
                    } else {
                        Ok(())
                    }
                });
                if let Err(gen_err) = gen_check {
                    let _ = self.manager.close(&host_id, &opened_raw.id);
                    self.prune_host_generation_if_idle(&host_id);
                    return Err(gen_err);
                }

                let opened = self
                    .list_client_tunnels(Some(&host_id))
                    .into_iter()
                    .find(|item| item.id == opened_raw.id)
                    .unwrap_or_else(|| ClientForwardTunnel {
                        id: opened_raw.id.clone(),
                        host_id: opened_raw.host_id.clone(),
                        local_host: opened_raw.local_host.clone(),
                        local_port: opened_raw.local_port,
                        remote_host: remote_host.unwrap_or_else(|| LOOPBACK_V4.to_string()),
                        remote_port: opened_raw.remote_port,
                        via: self.hub.via_of_host(&host_id),
                        created_at: opened_raw.created_at,
                    });

                let snapshot = self.build_snapshot(
                    &*port,
                    &host_id,
                    generation,
                    Some(info),
                    Some(part),
                    None,
                )?;
                Ok(json!({ "snapshot": snapshot, "opened": opened }))
            }
            "closeTunnel" => {
                check_allowed_keys(body, &["action", "hostId", "generation", "op", "tunnelId"])?;
                let tunnel_id = parse_strict_id(body.get("tunnelId"), MAX_TUNNEL_ID_CHARS)?;
                let owned = self
                    .list_client_tunnels(Some(&host_id))
                    .iter()
                    .any(|item| item.id == tunnel_id);
                if !owned {
                    return Err("not_found");
                }
                self.manager
                    .close(&host_id, &tunnel_id)
                    .map_err(|e| map_tunnel_error_code(&e))?;
                self.prune_host_generation_if_idle(&host_id);
                let snapshot =
                    self.build_snapshot(&*port, &host_id, generation, None, None, None)?;
                Ok(json!({ "snapshot": snapshot, "closedId": tunnel_id }))
            }
            "setToggle" => {
                check_allowed_keys(
                    body,
                    &["action", "hostId", "generation", "op", "field", "value"],
                )?;
                let field = body
                    .get("field")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if field != "allowUserForwards" && field != "allowLanForwards" {
                    return Err("invalid_request");
                }
                let value = body
                    .get("value")
                    .and_then(Value::as_bool)
                    .ok_or("invalid_request")?;
                let info = port.info().map_err(|e| map_tunnel_error_code(&e))?;
                let part = port.settings_get().map_err(|e| map_tunnel_error_code(&e))?;
                self.assert_generation(&host_id, generation)?;

                if !info.remote_data_control {
                    return Err("operation_restricted");
                }
                if field == "allowLanForwards" && value && !part.allow_user_forwards {
                    return Err("operation_restricted");
                }

                let patch = json!({ "remote": { field: value } });
                let updated_part = port
                    .settings_update(&patch)
                    .map_err(|e| map_tunnel_error_code(&e))?;
                self.assert_generation(&host_id, generation)?;

                if field == "allowUserForwards" && !value {
                    self.close_host(&host_id);
                } else if field == "allowLanForwards" && !value {
                    self.close_non_loopback_for_host(&host_id);
                }

                let snapshot = self.build_snapshot(
                    &*port,
                    &host_id,
                    generation,
                    Some(info),
                    Some(updated_part),
                    None,
                )?;
                serde_json::to_value(snapshot).map_err(|_| "request_failed")
            }
            "disconnectAll" => {
                check_allowed_keys(body, &["action", "hostId", "generation", "op", "confirmed"])?;
                if body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                    return Err("invalid_request");
                }
                let info = port.info().map_err(|e| map_tunnel_error_code(&e))?;
                self.assert_generation(&host_id, generation)?;
                if !info.remote_data_control {
                    return Err("operation_restricted");
                }
                let forwards = port
                    .disconnect_all_forwards()
                    .map_err(|e| map_tunnel_error_code(&e))?;
                self.assert_generation(&host_id, generation)?;
                self.close_host(&host_id);
                let snapshot = self.build_snapshot(
                    &*port,
                    &host_id,
                    generation,
                    Some(info),
                    None,
                    Some(forwards),
                )?;
                serde_json::to_value(snapshot).map_err(|_| "request_failed")
            }
            _ => Err("invalid_request"),
        }
    }

    fn close_non_loopback_for_host(&self, host_id: &str) {
        let existing = self.manager.list_client_tunnels(host_id, Some(host_id));
        for tunnel in existing {
            if !is_loopback_forward_host(&tunnel.remote_host) {
                let _ = self.manager.close(host_id, &tunnel.id);
            }
        }
        self.prune_host_generation_if_idle(host_id);
    }

    fn prune_host_generation_if_idle(&self, host_id: &str) {
        if !self.manager.has_active_for_host(host_id)
            && !self.manager.list_pending_owner_ids().contains(host_id)
        {
            let mut map = self
                .tunnel_generation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.remove(host_id);
        }
    }

    fn assert_generation(
        &self,
        host_id: &str,
        generation: u64,
    ) -> Result<Arc<dyn RemoteDataControlPort>, &'static str> {
        if self.closed.load(Ordering::Acquire) {
            return Err("session_closed");
        }
        let Some(current) = self.hub.settings_generation(host_id) else {
            return Err("agent_unavailable");
        };
        if current != generation {
            return Err("session_closed");
        }
        let port = self
            .hub
            .data_control_port(host_id)
            .map_err(|e| map_tunnel_error_code(&e))?;
        if port.generation() != generation {
            return Err("session_closed");
        }
        Ok(port)
    }

    fn read_ports(
        &self,
        port: &dyn RemoteDataControlPort,
        host_id: &str,
        generation: u64,
    ) -> Vec<DiscoveredLoopbackPort> {
        match port.list_host_ports() {
            Ok(listed) => return sanitize_ports(&listed),
            Err(err) if !err.is_unsupported_rpc() => return Vec::new(),
            Err(_) => {}
        }
        let discovered = match &self.discover_ports {
            Some(override_fn) => override_fn(host_id, generation),
            None => discover_remote_loopback_ports(&*self.hub, host_id, generation, None, None),
        };
        match discovered {
            Ok(ports) => sanitize_ports(&ports),
            Err(_) => Vec::new(),
        }
    }

    fn build_snapshot(
        &self,
        port: &dyn RemoteDataControlPort,
        host_id: &str,
        generation: u64,
        preloaded_info: Option<RemoteHostInfo>,
        preloaded_part: Option<RemoteHostForwardSettings>,
        preloaded_forwards: Option<UserForwardsStatus>,
    ) -> Result<WireHostTunnelsSnapshot, &'static str> {
        let info = match preloaded_info {
            Some(v) => v,
            None => port.info().map_err(|e| map_tunnel_error_code(&e))?,
        };
        let part = match preloaded_part {
            Some(v) => v,
            None => port.settings_get().map_err(|e| map_tunnel_error_code(&e))?,
        };
        self.assert_generation(host_id, generation)?;

        let remote_data_control = info.remote_data_control;
        let allow_user_forwards = part.allow_user_forwards;
        let allow_lan_forwards = allow_user_forwards && part.allow_lan_forwards;

        let mut active_forwards = Vec::new();
        let mut ports = Vec::new();
        if remote_data_control && allow_user_forwards {
            let forwards_status = match preloaded_forwards {
                Some(v) => Some(v),
                None => port.forwards_status().ok(),
            };
            let discovered = self.read_ports(port, host_id, generation);
            self.assert_generation(host_id, generation)?;
            if let Some(status) = forwards_status {
                active_forwards = sanitize_active_forwards(&status.active_tunnels);
            }
            ports = discovered;
        } else if remote_data_control && let Some(status) = preloaded_forwards {
            active_forwards = sanitize_active_forwards(&status.active_tunnels);
        }

        Ok(WireHostTunnelsSnapshot {
            host_id: host_id.to_string(),
            generation,
            remote_data_control,
            allow_user_forwards,
            allow_lan_forwards,
            active_forwards,
            ports,
            client_tunnels: self.list_client_tunnels(Some(host_id)),
        })
    }
}

impl Drop for LiveRemoteTunnelsService {
    fn drop(&mut self) {
        self.close();
    }
}

/// Desktop-local `tunnels` service wrapper enforcing `id == 0` and known-host membership,
/// matching `TunnelsService` in `native/desktop/preview/live-remote-tunnels.ts`.
pub struct TunnelsService {
    hub: Arc<dyn RemoteTunnelsHub>,
    inner: LiveRemoteTunnelsService,
}

impl TunnelsService {
    pub fn new(hub: Arc<dyn RemoteTunnelsHub>, options: LiveRemoteTunnelsOptions) -> Self {
        let inner = LiveRemoteTunnelsService::new(Arc::clone(&hub), options);
        Self { hub, inner }
    }

    pub fn handle(&self, id: usize, data: &Value) -> Result<Value, &'static str> {
        if id != 0 {
            return Err("invalid_session_id");
        }
        let known: HashSet<String> = self.hub.known_host_ids().into_iter().collect();
        self.inner.handle(data, Some(&known))
    }

    pub fn on_hub_event(&self, event: &RemoteHubEvent) {
        self.inner.on_hub_event(event);
    }

    pub fn list_client_tunnels(&self, host_id: Option<&str>) -> Vec<ClientForwardTunnel> {
        self.inner.list_client_tunnels(host_id)
    }

    pub fn close_host(&self, host_id: &str) {
        self.inner.close_host(host_id);
    }

    pub fn close(&self) {
        self.inner.close();
    }
}

fn check_allowed_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_open_tunnel_target(
    body: &Map<String, Value>,
    allow_lan_forwards: bool,
) -> Result<(Option<String>, u16), &'static str> {
    if let Some(target_val) = body.get("target") {
        if body.contains_key("remotePort") || body.contains_key("remoteHost") {
            return Err("invalid_request");
        }
        let target = target_val.as_str().ok_or("invalid_request")?;
        if target.encode_utf16().count() > MAX_TARGET_CHARS || target.chars().any(char::is_control)
        {
            return Err("invalid_request");
        }
        if let Some(parsed) = parse_custom_forward_target(target, allow_lan_forwards) {
            return Ok((parsed.remote_host, parsed.remote_port));
        }
        if parse_custom_forward_target(target, true).is_some() {
            return Err("operation_restricted");
        }
        return Err("invalid_request");
    }

    let port_num = parse_json_u64(body.get("remotePort")).ok_or("invalid_request")?;
    if !(1..=65_535).contains(&port_num) {
        return Err("invalid_request");
    }
    let remote_port = port_num as u16;
    if !is_valid_forward_port(remote_port) {
        return Err("invalid_request");
    }

    let remote_host = match body.get("remoteHost") {
        None => None,
        Some(host_val) => {
            let host = host_val.as_str().ok_or("invalid_request")?;
            if host.is_empty()
                || host.encode_utf16().count() > MAX_TARGET_CHARS
                || host.chars().any(char::is_control)
            {
                return Err("invalid_request");
            }
            let combined = format!("{host}:{remote_port}");
            if let Some(parsed) = parse_custom_forward_target(&combined, allow_lan_forwards) {
                parsed.remote_host
            } else if parse_custom_forward_target(&combined, true).is_some() {
                return Err("operation_restricted");
            } else {
                return Err("invalid_request");
            }
        }
    };

    Ok((remote_host, remote_port))
}
