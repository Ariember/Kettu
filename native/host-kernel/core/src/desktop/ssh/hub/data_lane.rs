//! Generation-scoped on-demand authenticated Data Lane manager bridging
//! [`ByteChannelDriver`] + [`FramedChannel`] directly to [`GenerationMuxRouter`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::desktop::ssh::channel::{
    CancelToken as ChannelCancelToken, ChannelConfig as SubprocessChannelConfig, ChannelTarget,
    ConnectRequest, LoopbackTarget, RecvEvent,
};
use crate::desktop::ssh::tunnels::{
    FrameTransport, GenerationMuxRouter, LaneTarget as TunnelLaneTarget, MuxStreamHandle,
    OpenStreamOptions, OutboundFrame as TunnelOutboundFrame, PortError as TunnelPortError,
};
use crate::transport::channel::{
    ChannelConfig as NoiseChannelConfig, ChannelMessage, FramedChannel, KEY_LEN,
};
use crate::transport::session::protocol::pong_json;
use crate::transport::session::{
    Hello, SessionConfig, WELCOME_TIMEOUT_MS, desktop_hello_features, parse_closing, parse_welcome,
};

use super::driver::{ByteChannelDriver, perform_noise_ik_handshake};
use super::types::HubIdentity;

const READER_POLL_SLICE: Duration = Duration::from_millis(150);
const WELCOME_POLL_SLICE: Duration = Duration::from_millis(50);

/// Parameters needed to dial an authenticated Data Lane bound to `(host_id, session_generation)`.
pub(super) struct DataLaneDialParams {
    pub host_id: String,
    pub session_generation: u64,
    pub target: ChannelTarget,
    pub loopback: LoopbackTarget,
    pub identity: HubIdentity,
    pub host_public_key: [u8; KEY_LEN],
    pub session_config: SessionConfig,
    pub channel_config: SubprocessChannelConfig,
    pub noise_config: NoiseChannelConfig,
    pub handshake_timeout: Duration,
}

struct ActiveDataLane {
    host_id: String,
    session_generation: u64,
    transport_gen: u64,
    driver: Arc<dyn ByteChannelDriver>,
    // Acquire `send_lock` before `channel` when encrypting and writing so Noise nonces
    // always reach the underlying stream in strict encryption order.
    send_lock: Mutex<()>,
    channel: Mutex<FramedChannel>,
    stop_flag: AtomicBool,
    reader: Mutex<Option<JoinHandle<()>>>,
}

impl ActiveDataLane {
    fn send_message(&self, message: &ChannelMessage) -> Result<(), TunnelPortError> {
        if self.stop_flag.load(Ordering::Acquire) {
            return Err(TunnelPortError::new("unavailable", "Data lane is closed"));
        }
        let _send_guard = self
            .send_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let wire = {
            let mut ch = self.channel.lock().unwrap_or_else(PoisonError::into_inner);
            if ch.is_closed() {
                return Err(TunnelPortError::new("unavailable", "Data lane is closed"));
            }
            ch.send_framed_bytes(message)
                .map_err(|err| TunnelPortError::new("unavailable", err.reason()))?
        };
        self.driver
            .send(self.transport_gen, &wire)
            .map_err(|err| TunnelPortError::new("unavailable", err.code()))
    }

    fn shutdown(&self, join_reader: bool) {
        self.stop_flag.store(true, Ordering::Release);
        {
            let mut ch = self.channel.lock().unwrap_or_else(PoisonError::into_inner);
            ch.close();
        }
        let _ = self.driver.close(self.transport_gen);
        if join_reader {
            let handle = self
                .reader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(h) = handle
                && h.thread().id() != thread::current().id()
            {
                let _ = h.join();
            }
        }
    }
}

struct DataLaneFrameTransport {
    manager: Weak<DataLaneManager>,
}

impl FrameTransport for DataLaneFrameTransport {
    fn send(
        &self,
        host_id: &str,
        generation: u64,
        frame: TunnelOutboundFrame,
    ) -> Result<(), TunnelPortError> {
        let Some(manager) = self.manager.upgrade() else {
            return Err(TunnelPortError::new("unavailable", "Data lane closed"));
        };
        let lane = {
            let guard = manager
                .active
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard
                .as_ref()
                .filter(|l| l.host_id == host_id && l.session_generation == generation)
                .cloned()
        };
        let Some(lane) = lane else {
            return Err(TunnelPortError::new("unavailable", "Data lane is closed"));
        };
        let msg = match frame {
            TunnelOutboundFrame::Json(value) => ChannelMessage::Json(value),
            TunnelOutboundFrame::Bytes { stream, data } => ChannelMessage::Bytes { stream, data },
        };
        if let Err(err) = lane.send_message(&msg) {
            manager.drop_lane_if_same(&lane, "Data lane write failed");
            return Err(err);
        }
        Ok(())
    }
}

/// Manages at most one active authenticated Data Lane per [`super::SshHostHub`], bridged
/// directly to [`GenerationMuxRouter`].
pub(super) struct DataLaneManager {
    driver: Arc<dyn ByteChannelDriver>,
    mux_router: Arc<GenerationMuxRouter>,
    dial_lock: Mutex<()>,
    active_dial_cancel: Mutex<Option<ChannelCancelToken>>,
    active: Mutex<Option<Arc<ActiveDataLane>>>,
    closed: AtomicBool,
}

impl DataLaneManager {
    pub(super) fn new(driver: Arc<dyn ByteChannelDriver>) -> Arc<Self> {
        Arc::new_cyclic(|weak| {
            let transport: Arc<dyn FrameTransport> = Arc::new(DataLaneFrameTransport {
                manager: Weak::clone(weak),
            });
            Self {
                driver,
                mux_router: Arc::new(GenerationMuxRouter::new(transport)),
                dial_lock: Mutex::new(()),
                active_dial_cancel: Mutex::new(None),
                active: Mutex::new(None),
                closed: AtomicBool::new(false),
            }
        })
    }

    pub(super) fn open_stream(
        self: &Arc<Self>,
        params: DataLaneDialParams,
        target: TunnelLaneTarget,
        meta: Option<Map<String, Value>>,
        options: OpenStreamOptions,
    ) -> Result<Arc<MuxStreamHandle>, TunnelPortError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(TunnelPortError::new("session_closed", "Host hub is closed"));
        }
        let host_id = params.host_id.clone();
        let generation = params.session_generation;
        self.ensure_lane(params, options.cancel.as_ref())?;
        self.mux_router
            .open_stream(&host_id, generation, target, meta, options)
    }

    fn ensure_lane(
        self: &Arc<Self>,
        params: DataLaneDialParams,
        caller_cancel: Option<&crate::desktop::ssh::tunnels::CancelToken>,
    ) -> Result<(), TunnelPortError> {
        let _dial_guard = self
            .dial_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.closed.load(Ordering::Acquire) {
            return Err(TunnelPortError::new("session_closed", "Host hub is closed"));
        }
        if caller_cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(TunnelPortError::new("unavailable", "Data lane cancelled"));
        }

        let stale = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = active.as_ref() {
                if !existing.stop_flag.load(Ordering::Acquire)
                    && existing.host_id == params.host_id
                    && existing.session_generation == params.session_generation
                {
                    return Ok(());
                }
                active.take()
            } else {
                None
            }
        };
        if let Some(old) = stale {
            old.shutdown(true);
            self.mux_router.close_host_generation(
                &old.host_id,
                old.session_generation,
                "Data lane replaced",
            );
        }

        let dial_cancel = ChannelCancelToken::new();
        {
            let mut guard = self
                .active_dial_cancel
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = Some(dial_cancel.clone());
        }
        let _caller_bridge = caller_cancel.map(|token| {
            let forward = dial_cancel.clone();
            token.on_cancel(move || forward.cancel())
        });

        let dial_res = self.dial_authenticated_lane(&params, &dial_cancel);
        {
            let mut guard = self
                .active_dial_cancel
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = None;
        }
        let (transport_gen, channel, leftover_messages) = dial_res?;

        if self.closed.load(Ordering::Acquire) || dial_cancel.is_cancelled() {
            let _ = self.driver.close(transport_gen);
            return Err(TunnelPortError::new("session_closed", "Data lane closed"));
        }

        let lane = Arc::new(ActiveDataLane {
            host_id: params.host_id.clone(),
            session_generation: params.session_generation,
            transport_gen,
            driver: Arc::clone(&self.driver),
            send_lock: Mutex::new(()),
            channel: Mutex::new(channel),
            stop_flag: AtomicBool::new(false),
            reader: Mutex::new(None),
        });

        {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            *active = Some(Arc::clone(&lane));
        }

        for msg in leftover_messages {
            self.dispatch_inbound_message(&lane, msg);
        }

        let weak_mgr = Arc::downgrade(self);
        let lane_for_thread = Arc::clone(&lane);
        let handle = thread::Builder::new()
            .name(format!("ssh-hub-data-{}", params.session_generation))
            .spawn(move || run_data_lane_reader(weak_mgr, lane_for_thread))
            .map_err(|_| {
                lane.shutdown(false);
                TunnelPortError::new("unavailable", "Failed to start data lane reader")
            })?;
        *lane.reader.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        Ok(())
    }

    fn dial_authenticated_lane(
        &self,
        params: &DataLaneDialParams,
        cancel: &ChannelCancelToken,
    ) -> Result<(u64, FramedChannel, Vec<ChannelMessage>), TunnelPortError> {
        let mut req = ConnectRequest::direct(params.target.clone(), params.loopback);
        req.config = params.channel_config.clone();
        req.cancel = Some(cancel.clone());

        let info = self
            .driver
            .start(req)
            .map_err(|err| TunnelPortError::new("unavailable", err.code()))?;
        let transport_gen = info.generation;

        let handshake = perform_noise_ik_handshake(
            &*self.driver,
            info.transport,
            transport_gen,
            &params.identity,
            params.host_public_key,
            params.noise_config,
            params.handshake_timeout,
            cancel,
        );
        let (mut channel, leftover_bytes) = match handshake {
            Ok(ok) => ok,
            Err(err) => {
                let _ = self.driver.close(transport_gen);
                return Err(err.to_tunnel_port_error());
            }
        };

        let features = desktop_hello_features(
            params.session_config.browser_feature,
            params.session_config.regions_channel,
        );
        let hello = Hello::data_lane(
            params.session_config.client.clone(),
            features,
            params.session_config.account_id.clone(),
        )
        .to_json();
        let hello_wire = match channel.send_framed_bytes(&ChannelMessage::Json(hello)) {
            Ok(wire) => wire,
            Err(err) => {
                let _ = self.driver.close(transport_gen);
                return Err(TunnelPortError::new("unavailable", err.reason()));
            }
        };
        let welcome_timeout = Duration::from_millis(
            params
                .session_config
                .welcome_timeout_ms
                .clamp(1, WELCOME_TIMEOUT_MS),
        );
        let deadline = Instant::now() + welcome_timeout;
        if let Err(err) = self
            .driver
            .send_with_timeout(transport_gen, &hello_wire, welcome_timeout)
        {
            let _ = self.driver.close(transport_gen);
            return Err(TunnelPortError::new("unavailable", err.code()));
        }

        let mut pending_msgs = Vec::new();
        if !leftover_bytes.is_empty()
            && let Err(err) = channel.feed(&leftover_bytes, |m| pending_msgs.push(m), |_| {})
        {
            let _ = self.driver.close(transport_gen);
            return Err(TunnelPortError::new("unavailable", err.reason()));
        }

        let mut welcomed = false;
        let mut post_welcome = Vec::new();
        loop {
            for msg in pending_msgs.drain(..) {
                if !welcomed {
                    match msg {
                        ChannelMessage::Json(ref val) => {
                            if let Some(reason) = parse_closing(val) {
                                let _ = self.driver.close(transport_gen);
                                return Err(TunnelPortError::new("unavailable", reason.as_str()));
                            }
                            if val.get("type").and_then(Value::as_str) == Some("ping") {
                                if let Ok(pong_wire) =
                                    channel.send_framed_bytes(&ChannelMessage::Json(pong_json()))
                                {
                                    let _ = self.driver.send(transport_gen, &pong_wire);
                                }
                                continue;
                            }
                            if parse_welcome(val).is_some() {
                                welcomed = true;
                            } else {
                                let _ = self.driver.close(transport_gen);
                                return Err(TunnelPortError::new(
                                    "unavailable",
                                    "Invalid data lane welcome",
                                ));
                            }
                        }
                        ChannelMessage::Bytes { .. } => {
                            let _ = self.driver.close(transport_gen);
                            return Err(TunnelPortError::new(
                                "unavailable",
                                "Unexpected binary frame before data lane welcome",
                            ));
                        }
                    }
                } else {
                    post_welcome.push(msg);
                }
            }
            if welcomed {
                return Ok((transport_gen, channel, post_welcome));
            }
            if cancel.is_cancelled() || self.closed.load(Ordering::Acquire) {
                let _ = self.driver.close(transport_gen);
                return Err(TunnelPortError::new("unavailable", "Data lane cancelled"));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = self.driver.close(transport_gen);
                return Err(TunnelPortError::new(
                    "timeout",
                    "Data lane welcome timed out",
                ));
            }
            match self
                .driver
                .recv(transport_gen, remaining.min(WELCOME_POLL_SLICE))
            {
                Ok(RecvEvent::Data(chunk)) => {
                    if !chunk.is_empty()
                        && let Err(err) = channel.feed(&chunk, |m| pending_msgs.push(m), |_| {})
                    {
                        let _ = self.driver.close(transport_gen);
                        return Err(TunnelPortError::new("unavailable", err.reason()));
                    }
                }
                Ok(RecvEvent::Timeout) => {}
                Ok(RecvEvent::Eof(_)) | Err(_) => {
                    let _ = self.driver.close(transport_gen);
                    return Err(TunnelPortError::new(
                        "unavailable",
                        "Data lane closed before welcome",
                    ));
                }
            }
        }
    }

    fn dispatch_inbound_message(&self, lane: &Arc<ActiveDataLane>, msg: ChannelMessage) -> bool {
        match msg {
            ChannelMessage::Json(value) => {
                if value.get("type").and_then(Value::as_str) == Some("ping") {
                    if lane
                        .send_message(&ChannelMessage::Json(pong_json()))
                        .is_err()
                    {
                        return false;
                    }
                    return true;
                }
                if value.get("type").and_then(Value::as_str) == Some("pong") {
                    return true;
                }
                if parse_closing(&value).is_some() {
                    return false;
                }
                let _ = self
                    .mux_router
                    .route_json(&lane.host_id, lane.session_generation, &value);
                true
            }
            ChannelMessage::Bytes { stream, data } => {
                let _ = self.mux_router.route_bytes(
                    &lane.host_id,
                    lane.session_generation,
                    stream,
                    &data,
                );
                true
            }
        }
    }

    fn drop_lane_if_same(&self, lane: &Arc<ActiveDataLane>, reason: &str) {
        let removed = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if active.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, lane)) {
                active.take()
            } else {
                None
            }
        };
        if let Some(old) = removed {
            old.shutdown(true);
            self.mux_router
                .close_host_generation(&old.host_id, old.session_generation, reason);
        }
    }

    pub(super) fn close_host(&self, host_id: &str, reason: &str) {
        if let Some(cancel) = self
            .active_dial_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            cancel.cancel();
        }
        let removed = {
            let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if active.as_ref().is_some_and(|l| l.host_id == host_id) {
                active.take()
            } else {
                None
            }
        };
        if let Some(lane) = removed {
            lane.shutdown(true);
        }
        self.mux_router.close_host(host_id, reason);
    }

    pub(super) fn close_all(&self, reason: &str) {
        self.closed.store(true, Ordering::Release);
        if let Some(cancel) = self
            .active_dial_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            cancel.cancel();
        }
        self.driver.cancel_current();
        let removed = self
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(lane) = removed {
            lane.shutdown(true);
        }
        let _ = self.driver.close_current();
        self.mux_router.close_all(reason);
    }
}

fn run_data_lane_reader(weak_mgr: Weak<DataLaneManager>, lane: Arc<ActiveDataLane>) {
    let mut messages = Vec::new();
    let reason = loop {
        if lane.stop_flag.load(Ordering::Acquire) {
            break "Data lane closed";
        }
        match lane.driver.recv(lane.transport_gen, READER_POLL_SLICE) {
            Ok(RecvEvent::Data(chunk)) => {
                if chunk.is_empty() {
                    continue;
                }
                messages.clear();
                let feed_res = {
                    let mut ch = lane.channel.lock().unwrap_or_else(PoisonError::into_inner);
                    ch.feed(&chunk, |m| messages.push(m), |_| {})
                };
                if feed_res.is_err() {
                    break "Data lane channel error";
                }
                let Some(mgr) = weak_mgr.upgrade() else {
                    break "Data lane dropped";
                };
                let mut keep_going = true;
                for msg in messages.drain(..) {
                    if !mgr.dispatch_inbound_message(&lane, msg) {
                        keep_going = false;
                        break;
                    }
                }
                if !keep_going {
                    break "Data lane closing";
                }
            }
            Ok(RecvEvent::Timeout) => {}
            Ok(RecvEvent::Eof(_)) => break "Data lane disconnected",
            Err(_) => break "Data lane transport closed",
        }
    };

    lane.stop_flag.store(true, Ordering::Release);
    if let Some(mgr) = weak_mgr.upgrade() {
        let mut active = mgr.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &lane)) {
            active.take();
        }
        drop(active);
        let _ = lane.driver.close(lane.transport_gen);
        mgr.mux_router
            .close_host_generation(&lane.host_id, lane.session_generation, reason);
    }
}
