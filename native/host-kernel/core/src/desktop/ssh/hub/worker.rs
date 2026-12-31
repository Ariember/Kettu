//! Worker-owned connection runtime integrating [`ByteChannelDriver`] (`ChannelManager`),
//! Noise IK [`FramedChannel`], [`HostSessionEngine`], [`DataLaneManager`], and
//! [`GenerationClientForwards`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use crate::desktop::ssh::channel::{
    CancelToken as ChannelCancelToken, ChannelError as SubprocessChannelError, ConnectMode,
    ConnectRequest, DaemonBootstrap, ExitSummary, LoopbackTarget, RecvEvent, SshProblem,
    TransportProblem, WslProblem,
};
use crate::desktop::ssh::tunnels::{
    ClientForwards, ClientForwardsOptions, ForwardTransport, GenerationClientForwards,
    SendBytesOutcome,
};
use crate::transport::channel::{ChannelMessage, FramedChannel, KEY_LEN};
use crate::transport::session::{
    ChannelFrame, ClosingReason, DATA_LANE_FEATURE, FramePriority, HostSessionEngine,
    ReconnectPlan, SessionError, SessionEvent, SessionPhase, Welcome,
};

use super::data_lane::{DataLaneDialParams, DataLaneManager};
use super::driver::{ByteChannelDriver, perform_noise_ik_handshake};
use super::types::{
    DEFAULT_EVENT_QUEUE_CAPACITY, HubError, HubEvent, HubSnapshot, HubState, MAX_SAFE_GENERATION,
    RpcResponse, SanitizedError, SshHostHubConfig, decode_canonical_x25519_key, derive_host_id,
    sanitize_welcome,
};

const READER_POLL_SLICE: Duration = Duration::from_millis(150);
const CANCEL_WAIT_SLICE: Duration = Duration::from_millis(50);

pub(super) struct SyncReply<T> {
    state: Mutex<Option<T>>,
    cv: Condvar,
}

impl<T> SyncReply<T> {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    pub(super) fn resolve(&self, value: T) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(value);
            self.cv.notify_all();
        }
    }

    pub(super) fn wait(&self) -> Option<T> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while guard.is_none() {
            guard = self.cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
        guard.take()
    }

    pub(super) fn wait_timeout_cancel(
        &self,
        timeout: Duration,
        cancel: Option<&ChannelCancelToken>,
    ) -> Result<T, HubError> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(value) = guard.take() {
                return Ok(value);
            }
            if cancel.is_some_and(ChannelCancelToken::is_cancelled) {
                return Err(HubError::Cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HubError::HandshakeTimeout);
            }
            let slice = if cancel.is_some() {
                remaining.min(CANCEL_WAIT_SLICE)
            } else {
                remaining
            };
            let (next, _) = self
                .cv
                .wait_timeout(guard, slice)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next;
        }
    }
}

pub(super) type ConnectWaiter = SyncReply<Result<HubSnapshot, HubError>>;
pub(super) type RpcWaiter = SyncReply<Result<RpcResponse, HubError>>;

pub(super) struct EventQueueState {
    closed: bool,
    events: VecDeque<HubEvent>,
}

pub(super) type EventQueue = Arc<(Mutex<EventQueueState>, Condvar)>;

/// Bounded event subscription yielding sanitized lifecycle and host/follow events.
pub struct HubEventSubscription {
    id: u64,
    queue: EventQueue,
    hub: Weak<HubInner>,
}

impl HubEventSubscription {
    pub(super) fn new(id: u64, queue: EventQueue, hub: Weak<HubInner>) -> Self {
        Self { id, queue, hub }
    }

    pub fn try_recv(&self) -> Option<HubEvent> {
        let (lock, _) = &*self.queue;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.events.pop_front()
    }

    pub fn recv(&self) -> Option<HubEvent> {
        let (lock, cv) = &*self.queue;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(ev) = state.events.pop_front() {
                return Some(ev);
            }
            if state.closed {
                return None;
            }
            state = cv.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<HubEvent> {
        let deadline = Instant::now() + timeout;
        let (lock, cv) = &*self.queue;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(ev) = state.events.pop_front() {
                return Some(ev);
            }
            if state.closed {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, _) = cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }
}

impl Drop for HubEventSubscription {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            let mut shared = hub.shared.lock().unwrap_or_else(PoisonError::into_inner);
            shared.subscribers.remove(&self.id);
        }
    }
}

pub(super) enum WorkerInput {
    Connect {
        waiter: Option<Arc<ConnectWaiter>>,
        enable_background: bool,
    },
    Reconnect,
    Disconnect,
    Close,
    Rpc {
        generation: u64,
        caller_id: i64,
        method: String,
        params: Value,
        timeout_ms: Option<u64>,
        upload: Option<Vec<u8>>,
        waiter: Arc<RpcWaiter>,
    },
    CancelRpc {
        generation: u64,
        caller_id: i64,
        reply: Arc<SyncReply<Result<bool, HubError>>>,
    },
    Notify {
        generation: u64,
        method: String,
        params: Value,
        reply: Arc<SyncReply<Result<(), HubError>>>,
    },
    SendPace {
        generation: u64,
        ms: u64,
        reply: Arc<SyncReply<Result<bool, HubError>>>,
    },
    SendRename {
        generation: u64,
        name: String,
        reply: Arc<SyncReply<Result<(), HubError>>>,
    },
    PingNow {
        generation: u64,
        reply: Arc<SyncReply<Result<bool, HubError>>>,
    },
    FlushAck {
        generation: u64,
        reply: Arc<SyncReply<Result<bool, HubError>>>,
    },
    ControlForwardJson {
        generation: u64,
        message: Value,
    },
    ControlForwardBytes {
        generation: u64,
        host_id: String,
        stream: u32,
        data: Vec<u8>,
    },
    ControlBytes {
        transport_gen: u64,
        bytes: Vec<u8>,
    },
    ControlEof {
        transport_gen: u64,
        summary: ExitSummary,
    },
}

struct InboxState {
    closed: bool,
    items: VecDeque<WorkerInput>,
}

pub(super) struct WorkerInbox {
    state: Mutex<InboxState>,
    cv: Condvar,
}

impl WorkerInbox {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(InboxState {
                closed: false,
                items: VecDeque::new(),
            }),
            cv: Condvar::new(),
        }
    }

    pub(super) fn push(&self, input: WorkerInput) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        guard.items.push_back(input);
        self.cv.notify_one();
        true
    }

    pub(super) fn push_close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !guard.closed {
            guard.closed = true;
            guard.items.push_back(WorkerInput::Close);
            self.cv.notify_all();
        }
    }

    pub(super) fn drain_remaining(&self) -> Vec<WorkerInput> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.items.drain(..).collect()
    }

    fn try_pop(&self) -> Option<WorkerInput> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Some(WorkerInput::Close);
        }
        guard.items.pop_front()
    }

    fn pop_wait(&self, timeout: Option<Duration>) -> Option<WorkerInput> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Some(WorkerInput::Close);
        }
        if let Some(item) = guard.items.pop_front() {
            return Some(item);
        }
        match timeout {
            Some(wait) if wait.is_zero() => None,
            Some(wait) => {
                let (mut next, _) = self
                    .cv
                    .wait_timeout(guard, wait)
                    .unwrap_or_else(PoisonError::into_inner);
                if next.closed {
                    return Some(WorkerInput::Close);
                }
                next.items.pop_front()
            }
            None => {
                while guard.items.is_empty() && !guard.closed {
                    guard = self.cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
                }
                if guard.closed {
                    return Some(WorkerInput::Close);
                }
                guard.items.pop_front()
            }
        }
    }
}

pub(super) struct HubSharedState {
    pub(super) closed: bool,
    pub(super) generation_exhausted: bool,
    pub(super) state: HubState,
    pub(super) generation: u64,
    pub(super) host_id: Option<String>,
    pub(super) host_public_key: Option<[u8; KEY_LEN]>,
    pub(super) loopback: Option<LoopbackTarget>,
    pub(super) welcome: Option<Welcome>,
    pub(super) bootstrap: Option<DaemonBootstrap>,
    pub(super) terminal_allowed: bool,
    pub(super) supports_data_lane: bool,
    pub(super) last_error: Option<SanitizedError>,
    pub(super) next_caller_id: i64,
    pub(super) next_sub_id: u64,
    pub(super) subscribers: HashMap<u64, EventQueue>,
}

pub(super) struct HubInner {
    pub(super) config: SshHostHubConfig,
    pub(super) generation_offset: u64,
    pub(super) control_driver: Arc<dyn ByteChannelDriver>,
    pub(super) data_lane: Arc<DataLaneManager>,
    pub(super) client_forwards: Arc<GenerationClientForwards>,
    pub(super) inbox: Arc<WorkerInbox>,
    pub(super) shared: Mutex<HubSharedState>,
    pub(super) disconnect_epoch: AtomicU64,
    pub(super) active_attempt_cancel: Mutex<Option<ChannelCancelToken>>,
    pub(super) worker_thread: Mutex<Option<JoinHandle<()>>>,
}

impl HubInner {
    pub(super) fn new(
        config: SshHostHubConfig,
        generation_offset: u64,
        control_driver: Arc<dyn ByteChannelDriver>,
        data_driver: Arc<dyn ByteChannelDriver>,
    ) -> Arc<Self> {
        let host_id = config.expected_host_public_key.as_ref().map(derive_host_id);
        let loopback = match config.mode {
            ConnectMode::Direct { target } => Some(target),
            ConnectMode::Bootstrap { .. } => None,
        };
        Arc::new(Self {
            config: config.clone(),
            generation_offset,
            control_driver,
            data_lane: DataLaneManager::new(data_driver),
            client_forwards: Arc::new(GenerationClientForwards::new()),
            inbox: Arc::new(WorkerInbox::new()),
            shared: Mutex::new(HubSharedState {
                closed: false,
                generation_exhausted: false,
                state: HubState::Idle,
                generation: 0,
                host_id,
                host_public_key: config.expected_host_public_key,
                loopback,
                welcome: None,
                bootstrap: None,
                terminal_allowed: false,
                supports_data_lane: false,
                last_error: None,
                next_caller_id: 1,
                next_sub_id: 1,
                subscribers: HashMap::new(),
            }),
            disconnect_epoch: AtomicU64::new(0),
            active_attempt_cancel: Mutex::new(None),
            worker_thread: Mutex::new(None),
        })
    }

    pub(super) fn snapshot(&self) -> HubSnapshot {
        let shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        HubSnapshot {
            state: shared.state,
            generation: shared.generation,
            host_id: shared.host_id.clone(),
            device_id: self.config.identity.device_id().to_owned(),
            transport: self.config.transport_kind(),
            loopback: shared.loopback,
            welcome: shared.welcome.clone(),
            bootstrap: shared.bootstrap.clone(),
            terminal_allowed: shared.terminal_allowed,
            supports_data_lane: shared.supports_data_lane,
            last_error: shared.last_error.clone(),
        }
    }

    pub(super) fn subscribe(self: &Arc<Self>) -> HubEventSubscription {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let id = shared.next_sub_id;
        shared.next_sub_id = shared.next_sub_id.saturating_add(1);
        let queue = Arc::new((
            Mutex::new(EventQueueState {
                closed: shared.closed,
                events: VecDeque::new(),
            }),
            Condvar::new(),
        ));
        if !shared.closed {
            shared.subscribers.insert(id, Arc::clone(&queue));
        }
        HubEventSubscription::new(id, queue, Arc::downgrade(self))
    }

    pub(super) fn emit_event(&self, event: HubEvent) {
        let queues: Vec<EventQueue> = {
            let shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return;
            }
            shared.subscribers.values().cloned().collect()
        };
        for queue in queues {
            push_bounded_event(&queue, event.clone());
        }
    }

    fn close_all_subscribers(&self) {
        let queues: Vec<EventQueue> = {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            shared.subscribers.drain().map(|(_, q)| q).collect()
        };
        for queue in queues {
            let (lock, cv) = &*queue;
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            cv.notify_all();
        }
    }

    pub(super) fn allocate_caller_id(&self) -> Result<i64, HubError> {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.closed {
            return Err(HubError::Closed);
        }
        let id = shared.next_caller_id;
        shared.next_caller_id = shared
            .next_caller_id
            .checked_add(1)
            .ok_or(HubError::Closed)?;
        Ok(id)
    }

    pub(super) fn require_worker_running(&self) -> Result<(), HubError> {
        {
            let shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(HubError::Closed);
            }
        }
        let worker = self
            .worker_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if worker.is_none() {
            return Err(HubError::NotOnline);
        }
        Ok(())
    }

    pub(super) fn ensure_worker_started(self: &Arc<Self>) -> Result<(), HubError> {
        let mut worker = self
            .worker_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        {
            let shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return Err(HubError::Closed);
            }
            if shared.generation_exhausted {
                return Err(HubError::Protocol("generation_overflow"));
            }
        }
        if worker.is_some() {
            return Ok(());
        }
        let inner = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("ssh-hub-worker".to_owned())
            .spawn(move || run_worker(inner))
            .map_err(|_| HubError::Protocol("worker_spawn_failed"))?;
        *worker = Some(handle);
        Ok(())
    }

    pub(super) fn disconnect(&self) {
        self.disconnect_epoch.fetch_add(1, Ordering::AcqRel);
        self.cancel_inflight_attempt();
        let emit_idle_disconnect = {
            let worker = self
                .worker_thread
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if worker.is_some() {
                let _ = self.inbox.push(WorkerInput::Disconnect);
                None
            } else {
                let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
                if shared.closed {
                    None
                } else {
                    let changed =
                        shared.state != HubState::Disconnected || shared.last_error.is_some();
                    shared.state = HubState::Disconnected;
                    shared.last_error = None;
                    changed.then(|| (shared.generation, shared.host_id.clone()))
                }
            }
        };
        if let Some((generation, host_id)) = emit_idle_disconnect {
            self.emit_event(HubEvent::StateChanged {
                state: HubState::Disconnected,
                generation,
                host_id,
                error: None,
            });
        }
    }

    pub(super) fn cancel_inflight_attempt(&self) {
        if let Some(token) = self
            .active_attempt_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            token.cancel();
        }
        self.control_driver.cancel_current();
    }

    pub(super) fn data_lane_dial_params(
        &self,
        host_id: &str,
        generation: u64,
    ) -> Result<DataLaneDialParams, HubError> {
        let shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.closed {
            return Err(HubError::Closed);
        }
        if shared.state != HubState::Online {
            return Err(HubError::NotOnline);
        }
        if shared.host_id.as_deref() != Some(host_id) {
            return Err(HubError::NotOnline);
        }
        if shared.generation != generation {
            return Err(HubError::StaleGeneration {
                active: shared.generation,
                requested: generation,
            });
        }
        if !shared.supports_data_lane {
            return Err(HubError::OperationRestricted("data_lane_unsupported"));
        }
        let host_public_key = shared
            .host_public_key
            .ok_or(HubError::UnauthenticatedHost("missing_verified_host_key"))?;
        let loopback = shared.loopback.ok_or(HubError::NotOnline)?;
        Ok(DataLaneDialParams {
            host_id: host_id.to_owned(),
            session_generation: generation,
            target: self.config.target.clone(),
            loopback,
            identity: self.config.identity.clone(),
            host_public_key,
            session_config: self.config.session.clone(),
            channel_config: self.config.channel.clone(),
            noise_config: self.config.noise,
            handshake_timeout: self.config.reconnect.handshake_timeout,
        })
    }

    pub(super) fn close(&self) {
        let (closed_event, closed_queues) = {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            let was = shared.closed;
            shared.closed = true;
            shared.state = HubState::Closed;
            shared.terminal_allowed = false;
            shared.supports_data_lane = false;
            if was {
                (None, Vec::new())
            } else {
                (
                    Some(HubEvent::Closed {
                        generation: shared.generation,
                        host_id: shared.host_id.clone(),
                    }),
                    shared.subscribers.values().cloned().collect(),
                )
            }
        };
        if let Some(event) = closed_event {
            for queue in closed_queues {
                push_bounded_event(&queue, event.clone());
            }
        }
        self.cancel_inflight_attempt();
        self.data_lane.close_all("Host hub closed");
        self.client_forwards.close_all();
        self.inbox.push_close();

        let handle = self
            .worker_thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(h) = handle
            && h.thread().id() != thread::current().id()
        {
            let _ = h.join();
        }
        let _ = self.control_driver.close_current();
        resolve_drained_inbox_closed(&self.inbox);
        self.close_all_subscribers();
    }
}

fn push_bounded_event(queue: &EventQueue, event: HubEvent) {
    let (lock, cv) = queue.as_ref();
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if state.closed {
        return;
    }
    if state.events.len() >= DEFAULT_EVENT_QUEUE_CAPACITY {
        if let Some(pos) = state.events.iter().position(|e| {
            matches!(
                e,
                HubEvent::HostEvent { .. } | HubEvent::TerminalEvent { .. } | HubEvent::Pong { .. }
            )
        }) {
            state.events.remove(pos);
        } else {
            state.events.pop_front();
        }
    }
    state.events.push_back(event);
    cv.notify_one();
}

struct ControlForwardTransport {
    host_id: String,
    generation: u64,
    inbox: Arc<WorkerInbox>,
    next_stream: Arc<AtomicU64>,
}

impl ForwardTransport for ControlForwardTransport {
    fn send_json(&self, message: Value) -> bool {
        self.inbox.push(WorkerInput::ControlForwardJson {
            generation: self.generation,
            message,
        })
    }

    fn send_bytes(&self, stream: u32, data: Vec<u8>) -> SendBytesOutcome {
        if self.inbox.push(WorkerInput::ControlForwardBytes {
            generation: self.generation,
            host_id: self.host_id.clone(),
            stream,
            data,
        }) {
            SendBytesOutcome::Pending
        } else {
            SendBytesOutcome::Disconnected
        }
    }

    fn next_stream(&self) -> u32 {
        let raw = self.next_stream.fetch_add(2, Ordering::Relaxed);
        ((raw % (u32::MAX as u64 - 1)) as u32) | 1
    }
}

struct ActiveReader {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

fn map_generation(offset: u64, engine_gen: u64) -> Option<u64> {
    if engine_gen == 0 {
        return None;
    }
    offset
        .checked_add(engine_gen)
        .filter(|&mapped| (1..=MAX_SAFE_GENERATION).contains(&mapped))
}

fn unmap_generation(offset: u64, external_gen: u64) -> Option<u64> {
    if external_gen == 0 || external_gen > MAX_SAFE_GENERATION {
        return None;
    }
    let engine_gen = external_gen.checked_sub(offset)?;
    (engine_gen >= 1).then_some(engine_gen)
}

fn resolve_drained_inbox_closed(inbox: &WorkerInbox) {
    for input in inbox.drain_remaining() {
        match input {
            WorkerInput::Connect {
                waiter: Some(w), ..
            } => w.resolve(Err(HubError::Closed)),
            WorkerInput::Rpc { waiter, .. } => waiter.resolve(Err(HubError::Closed)),
            WorkerInput::CancelRpc { reply, .. }
            | WorkerInput::SendPace { reply, .. }
            | WorkerInput::PingNow { reply, .. }
            | WorkerInput::FlushAck { reply, .. } => reply.resolve(Err(HubError::Closed)),
            WorkerInput::Notify { reply, .. } | WorkerInput::SendRename { reply, .. } => {
                reply.resolve(Err(HubError::Closed));
            }
            _ => {}
        }
    }
}

struct WorkerRuntime {
    inner: Arc<HubInner>,
    epoch: Instant,
    engine: HostSessionEngine,
    active_channel: Option<FramedChannel>,
    active_transport_gen: Option<u64>,
    active_reader: Option<ActiveReader>,
    connect_waiters: Vec<Arc<ConnectWaiter>>,
    rpc_waiters: HashMap<i64, Arc<RpcWaiter>>,
    next_stream: Arc<AtomicU64>,
    next_reconnect_at: Option<Instant>,
    consecutive_failures: u32,
    ever_connected: bool,
    engine_ever_started: bool,
    generation_exhausted: bool,
    seen_disconnect_epoch: u64,
    background_reconnect: bool,
    user_disconnected: bool,
    rebootstrap_next: bool,
    pinned_host_key: Option<[u8; KEY_LEN]>,
    pinned_host_id: Option<String>,
    known_loopback: Option<LoopbackTarget>,
    last_bootstrap: Option<DaemonBootstrap>,
    last_closing_reason: Option<ClosingReason>,
    last_protocol_error: Option<&'static str>,
}

impl WorkerRuntime {
    fn new(inner: Arc<HubInner>) -> Self {
        let pinned_host_key = inner.config.expected_host_public_key;
        let pinned_host_id = pinned_host_key.as_ref().map(derive_host_id);
        let known_loopback = match inner.config.mode {
            ConnectMode::Direct { target } => Some(target),
            ConnectMode::Bootstrap { .. } => None,
        };
        let seen_disconnect_epoch = inner.disconnect_epoch.load(Ordering::Acquire);
        let engine = HostSessionEngine::new(inner.config.session.clone());
        Self {
            inner,
            epoch: Instant::now(),
            engine,
            active_channel: None,
            active_transport_gen: None,
            active_reader: None,
            connect_waiters: Vec::new(),
            rpc_waiters: HashMap::new(),
            next_stream: Arc::new(AtomicU64::new(1)),
            next_reconnect_at: None,
            consecutive_failures: 0,
            ever_connected: false,
            engine_ever_started: false,
            generation_exhausted: false,
            seen_disconnect_epoch,
            background_reconnect: false,
            user_disconnected: false,
            rebootstrap_next: false,
            pinned_host_key,
            pinned_host_id,
            known_loopback,
            last_bootstrap: None,
            last_closing_reason: None,
            last_protocol_error: None,
        }
    }

    fn map_generation(&self, engine_gen: u64) -> Option<u64> {
        map_generation(self.inner.generation_offset, engine_gen)
    }

    fn unmap_generation(&self, external_gen: u64) -> Option<u64> {
        unmap_generation(self.inner.generation_offset, external_gen)
    }

    fn current_external_generation(&self) -> u64 {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
    }

    fn map_session_error(&self, err: SessionError, requested_ext_gen: u64) -> HubError {
        match err {
            SessionError::StaleGeneration { expected, .. } => HubError::StaleGeneration {
                active: self
                    .map_generation(expected)
                    .unwrap_or_else(|| self.current_external_generation()),
                requested: requested_ext_gen,
            },
            other => HubError::from(other),
        }
    }

    fn next_attempt_will_overflow(&self) -> bool {
        if self.generation_exhausted {
            return true;
        }
        let now_ms = self.now_ms();
        let can_resume = matches!(
            self.engine.phase(),
            SessionPhase::Detached {
                resume_expires_at_ms,
                ..
            } if now_ms < resume_expires_at_ms
        ) && self.engine.resume_token().is_some();

        let next_engine_gen = if can_resume || !self.engine_ever_started {
            self.engine.generation()
        } else {
            let expired_detached = matches!(
                self.engine.phase(),
                SessionPhase::Detached {
                    resume_expires_at_ms,
                    ..
                } if now_ms >= resume_expires_at_ms
            );
            let bump = if expired_detached { 2 } else { 1 };
            self.engine.generation().saturating_add(bump)
        };
        self.map_generation(next_engine_gen).is_none()
    }

    fn has_pending_disconnect(&self) -> bool {
        self.inner.disconnect_epoch.load(Ordering::Acquire) != self.seen_disconnect_epoch
    }

    fn now_ms(&self) -> u64 {
        self.epoch
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
            .saturating_add(1)
    }

    fn run(mut self) {
        loop {
            let wait = self.next_wait_duration();
            if let Some(input) = self.inner.inbox.pop_wait(wait)
                && !self.handle_input(input)
            {
                break;
            }
            while !self.is_hub_closed() {
                let Some(input) = self.inner.inbox.try_pop() else {
                    break;
                };
                if !self.handle_input(input) {
                    self.shutdown_runtime();
                    return;
                }
            }
            if self.is_hub_closed() {
                break;
            }

            let now_ms = self.now_ms();
            self.engine.poll(now_ms);
            self.process_engine_outputs();

            if let Some(due) = self.next_reconnect_at
                && Instant::now() >= due
                && !self.user_disconnected
                && !self.generation_exhausted
                && !self.has_pending_disconnect()
                && self.active_transport_gen.is_none()
            {
                self.next_reconnect_at = None;
                self.begin_attempt();
            }
        }

        self.shutdown_runtime();
    }

    fn is_hub_closed(&self) -> bool {
        self.inner
            .shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
    }

    fn next_wait_duration(&self) -> Option<Duration> {
        let now_ms = self.now_ms();
        let engine_wait = self
            .engine
            .next_deadline_ms()
            .map(|deadline| Duration::from_millis(deadline.saturating_sub(now_ms)));
        let reconnect_wait = self
            .next_reconnect_at
            .map(|due| due.saturating_duration_since(Instant::now()));
        match (engine_wait, reconnect_wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn handle_input(&mut self, input: WorkerInput) -> bool {
        match input {
            WorkerInput::Close => return false,
            WorkerInput::Connect {
                waiter,
                enable_background,
            } => {
                if self.generation_exhausted {
                    if let Some(w) = waiter {
                        w.resolve(Err(HubError::Protocol("generation_overflow")));
                    }
                    return true;
                }
                if enable_background {
                    self.background_reconnect = true;
                }
                self.user_disconnected = false;
                if self.engine.is_online() {
                    if let Some(w) = waiter {
                        w.resolve(Ok(self.inner.snapshot()));
                    }
                    return true;
                }
                if let Some(w) = waiter {
                    self.connect_waiters.push(w);
                }
                self.next_reconnect_at = None;
                if self.active_transport_gen.is_none() {
                    self.begin_attempt();
                }
            }
            WorkerInput::Reconnect => {
                if self.generation_exhausted {
                    return true;
                }
                self.user_disconnected = false;
                self.background_reconnect = true;
                self.next_reconnect_at = None;
                if !self.engine.is_online() && self.active_transport_gen.is_none() {
                    self.begin_attempt();
                }
            }
            WorkerInput::Disconnect => {
                self.handle_user_disconnect();
            }
            WorkerInput::Rpc {
                generation,
                caller_id,
                method,
                params,
                timeout_ms,
                upload,
                waiter,
            } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    waiter.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let now_ms = self.now_ms();
                let upload = if let Some(data) = upload {
                    let Ok(id) = u32::try_from(self.next_stream.fetch_add(2, Ordering::Relaxed))
                    else {
                        waiter.resolve(Err(HubError::OperationRestricted("stream_id_exhausted")));
                        return true;
                    };
                    Some((id, data))
                } else {
                    None
                };
                match self.engine.send_request_with_upload(
                    engine_gen, caller_id, method, params, upload, timeout_ms, now_ms,
                ) {
                    Ok(_) => {
                        self.rpc_waiters.insert(caller_id, waiter);
                        self.process_engine_outputs();
                    }
                    Err(err) => {
                        waiter.resolve(Err(self.map_session_error(err, generation)));
                    }
                }
            }
            WorkerInput::CancelRpc {
                generation,
                caller_id,
                reply,
            } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    reply.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let now_ms = self.now_ms();
                let res = self
                    .engine
                    .cancel_request(engine_gen, caller_id, now_ms)
                    .map_err(|err| self.map_session_error(err, generation));
                if matches!(res, Ok(true))
                    && let Some(waiter) = self.rpc_waiters.remove(&caller_id)
                {
                    waiter.resolve(Err(HubError::Cancelled));
                }
                self.process_engine_outputs();
                reply.resolve(res);
            }
            WorkerInput::Notify {
                generation,
                method,
                params,
                reply,
            } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    reply.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let res = self
                    .engine
                    .send_notify(engine_gen, &method, params)
                    .map_err(|err| self.map_session_error(err, generation));
                self.process_engine_outputs();
                reply.resolve(res);
            }
            WorkerInput::SendPace {
                generation,
                ms,
                reply,
            } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    reply.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let res = self
                    .engine
                    .send_pace(engine_gen, ms)
                    .map_err(|err| self.map_session_error(err, generation));
                self.process_engine_outputs();
                reply.resolve(res);
            }
            WorkerInput::SendRename {
                generation,
                name,
                reply,
            } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    reply.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let res = self
                    .engine
                    .send_rename(engine_gen, &name)
                    .map_err(|err| self.map_session_error(err, generation));
                self.process_engine_outputs();
                reply.resolve(res);
            }
            WorkerInput::PingNow { generation, reply } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    reply.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let now_ms = self.now_ms();
                let res = self
                    .engine
                    .ping_now(engine_gen, now_ms)
                    .map_err(|err| self.map_session_error(err, generation));
                self.process_engine_outputs();
                reply.resolve(res);
            }
            WorkerInput::FlushAck { generation, reply } => {
                let Some(engine_gen) = self.unmap_generation(generation) else {
                    reply.resolve(Err(HubError::StaleGeneration {
                        active: self.current_external_generation(),
                        requested: generation,
                    }));
                    return true;
                };
                let res = self
                    .engine
                    .flush_ack(engine_gen)
                    .map_err(|err| self.map_session_error(err, generation));
                self.process_engine_outputs();
                reply.resolve(res);
            }
            WorkerInput::ControlForwardJson {
                generation,
                message,
            } => {
                if self.engine.is_online()
                    && self.map_generation(self.engine.generation()) == Some(generation)
                {
                    let _ = self.send_control_message(&ChannelMessage::Json(message));
                }
            }
            WorkerInput::ControlForwardBytes {
                generation,
                host_id,
                stream,
                data,
            } => {
                if self.engine.is_online()
                    && self.map_generation(self.engine.generation()) == Some(generation)
                {
                    let len = data.len();
                    if self
                        .send_control_message(&ChannelMessage::Bytes { stream, data })
                        .is_ok()
                        && let Some(cf) = self.inner.client_forwards.get(&host_id, generation)
                    {
                        cf.ack_bytes_sent(stream, len);
                    }
                }
            }
            WorkerInput::ControlBytes {
                transport_gen,
                bytes,
            } => {
                if self.active_transport_gen != Some(transport_gen) {
                    return true;
                }
                self.handle_control_bytes(&bytes);
            }
            WorkerInput::ControlEof {
                transport_gen,
                summary,
            } => {
                if self.active_transport_gen != Some(transport_gen) {
                    return true;
                }
                self.handle_control_eof(summary);
            }
        }
        true
    }

    fn begin_attempt(&mut self) {
        if self.is_hub_closed() || self.user_disconnected || self.has_pending_disconnect() {
            return;
        }
        if self.next_attempt_will_overflow() {
            self.trigger_generation_overflow();
            return;
        }
        self.last_closing_reason = None;
        self.last_protocol_error = None;

        let target_state = if self.ever_connected {
            HubState::Reconnecting
        } else {
            HubState::Connecting
        };
        self.set_state(target_state, None);

        let attempt_cancel = ChannelCancelToken::new();
        {
            let mut slot = self
                .inner
                .active_attempt_cancel
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *slot = Some(attempt_cancel.clone());
        }
        // Re-check after installing the cancel slot so a concurrent close() or disconnect()
        // cannot miss cancelling this attempt before the driver starts.
        if self.is_hub_closed() || self.has_pending_disconnect() {
            attempt_cancel.cancel();
            self.clear_attempt_cancel();
            let err = if self.is_hub_closed() {
                HubError::Closed
            } else {
                HubError::Cancelled
            };
            self.settle_connect_waiters_err(err);
            return;
        }

        let used_cached_direct = self.known_loopback.is_some()
            && self.pinned_host_key.is_some()
            && !self.rebootstrap_next;
        let connect_mode = if used_cached_direct {
            ConnectMode::Direct {
                target: self.known_loopback.expect("checked is_some"),
            }
        } else {
            match &self.inner.config.mode {
                ConnectMode::Direct { target } => ConnectMode::Direct { target: *target },
                ConnectMode::Bootstrap {
                    device,
                    expected_public_key,
                } => {
                    let pinned = self
                        .pinned_host_key
                        .map(|k| STANDARD.encode(k))
                        .or_else(|| expected_public_key.clone());
                    ConnectMode::Bootstrap {
                        device: device.clone(),
                        expected_public_key: pinned,
                    }
                }
            }
        };

        let request = ConnectRequest {
            target: self.inner.config.target.clone(),
            mode: connect_mode,
            config: self.inner.config.channel.clone(),
            cancel: Some(attempt_cancel.clone()),
        };

        let info = match self.inner.control_driver.start(request) {
            Ok(info) => info,
            Err(err) => {
                self.clear_attempt_cancel();
                if used_cached_direct
                    && matches!(self.inner.config.mode, ConnectMode::Bootstrap { .. })
                    && is_port_refused_error(&err)
                {
                    self.rebootstrap_next = true;
                }
                self.handle_attempt_failure(HubError::from(err));
                return;
            }
        };

        let transport_gen = info.generation;
        if self.is_hub_closed() || attempt_cancel.is_cancelled() || self.has_pending_disconnect() {
            self.clear_attempt_cancel();
            let _ = self.inner.control_driver.close(transport_gen);
            let err = if self.is_hub_closed() {
                HubError::Closed
            } else {
                HubError::Cancelled
            };
            self.handle_attempt_failure(err);
            return;
        }
        let verified_key = match self.verify_and_pin_host_key(&info) {
            Ok(key) => key,
            Err(err) => {
                self.clear_attempt_cancel();
                let _ = self.inner.control_driver.close(transport_gen);
                self.handle_attempt_failure(err);
                return;
            }
        };

        let handshake = perform_noise_ik_handshake(
            &*self.inner.control_driver,
            info.transport,
            transport_gen,
            &self.inner.config.identity,
            verified_key,
            self.inner.config.noise,
            self.inner.config.reconnect.handshake_timeout,
            &attempt_cancel,
        );
        self.clear_attempt_cancel();

        let (mut framed_channel, leftover_bytes) = match handshake {
            Ok(ok) => ok,
            Err(err) => {
                let _ = self.inner.control_driver.close(transport_gen);
                if used_cached_direct
                    && matches!(self.inner.config.mode, ConnectMode::Bootstrap { .. })
                    && matches!(
                        err,
                        HubError::Channel(SubprocessChannelError::BootstrapFailed {
                            problem: Some(
                                TransportProblem::Ssh(SshProblem::Refused)
                                    | TransportProblem::Wsl(WslProblem::Refused)
                            ),
                            ..
                        })
                    )
                {
                    self.rebootstrap_next = true;
                }
                self.handle_attempt_failure(err);
                return;
            }
        };

        if self.is_hub_closed() || attempt_cancel.is_cancelled() || self.has_pending_disconnect() {
            framed_channel.close();
            let _ = self.inner.control_driver.close(transport_gen);
            let err = if self.is_hub_closed() {
                HubError::Closed
            } else {
                HubError::Cancelled
            };
            self.handle_attempt_failure(err);
            return;
        }

        self.active_channel = Some(framed_channel);
        self.active_transport_gen = Some(transport_gen);

        let now_ms = self.now_ms();
        self.engine_ever_started = true;
        let engine_gen = match self.engine.begin_connect(false, now_ms) {
            Ok(generation) => generation,
            Err(err) => {
                self.close_active_transport();
                self.handle_attempt_failure(HubError::from(err));
                return;
            }
        };
        let Some(generation) = self.map_generation(engine_gen) else {
            self.trigger_generation_overflow();
            return;
        };
        {
            let mut shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                drop(shared);
                self.close_active_transport();
                self.settle_connect_waiters_err(HubError::Closed);
                return;
            }
            shared.generation = generation;
        }

        // Flush the initial `hello` frame before spawning the reader thread.
        self.flush_engine_outbound();
        if self.active_transport_gen != Some(transport_gen) {
            return;
        }

        if !leftover_bytes.is_empty() {
            self.handle_control_bytes(&leftover_bytes);
            if self.active_transport_gen != Some(transport_gen) {
                return;
            }
        }
        if self.is_hub_closed() || self.has_pending_disconnect() {
            self.close_active_transport();
            let err = if self.is_hub_closed() {
                HubError::Closed
            } else {
                HubError::Cancelled
            };
            self.settle_connect_waiters_err(err);
            return;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = Arc::clone(&stop);
        let driver_for_thread = Arc::clone(&self.inner.control_driver);
        let inbox_for_thread = Arc::clone(&self.inner.inbox);
        match thread::Builder::new()
            .name(format!("ssh-hub-reader-{transport_gen}"))
            .spawn(move || {
                run_control_reader(
                    driver_for_thread,
                    transport_gen,
                    stop_for_thread,
                    inbox_for_thread,
                )
            }) {
            Ok(handle) => {
                self.active_reader = Some(ActiveReader { stop, handle });
            }
            Err(_) => {
                self.close_active_transport();
                let _ = self
                    .engine
                    .on_transport_closed(self.engine.generation(), self.now_ms());
                self.handle_attempt_failure(HubError::Protocol("reader_spawn_failed"));
            }
        }
    }

    fn verify_and_pin_host_key(
        &mut self,
        info: &crate::desktop::ssh::channel::ConnectionInfo,
    ) -> Result<[u8; KEY_LEN], HubError> {
        if let Some(ref report) = info.bootstrap {
            let Some(ref host_info) = report.host else {
                return Err(HubError::UnauthenticatedHost("bootstrap_missing_host_info"));
            };
            let decoded = decode_canonical_x25519_key(&host_info.public_key).ok_or(
                HubError::UnauthenticatedHost("invalid_bootstrap_public_key"),
            )?;
            if derive_host_id(&decoded) != host_info.host_id {
                return Err(HubError::UnauthenticatedHost("bootstrap_host_id_mismatch"));
            }
            if let Some(expected) = self.pinned_host_key
                && expected != decoded
            {
                return Err(HubError::HostKeyMismatch);
            }
            self.pinned_host_key = Some(decoded);
            self.pinned_host_id = Some(host_info.host_id.clone());
            self.last_bootstrap = Some(report.clone());
            self.rebootstrap_next = false;
        }

        let Some(remote_key) = self.pinned_host_key else {
            return Err(HubError::UnauthenticatedHost(
                "missing_verified_host_public_key",
            ));
        };
        let host_id = self
            .pinned_host_id
            .get_or_insert_with(|| derive_host_id(&remote_key))
            .clone();
        self.known_loopback = Some(info.loopback);

        {
            let mut shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !shared.closed {
                shared.host_id = Some(host_id);
                shared.host_public_key = Some(remote_key);
                shared.loopback = Some(info.loopback);
                if let Some(ref boot) = self.last_bootstrap {
                    shared.bootstrap = Some(boot.clone());
                }
            }
        }
        Ok(remote_key)
    }

    fn handle_control_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || self.is_hub_closed() {
            return;
        }
        let mut decoded = Vec::new();
        let feed_res = match self.active_channel.as_mut() {
            Some(ch) => ch.feed(bytes, |m| decoded.push(m), |_| {}),
            None => return,
        };
        if let Err(err) = feed_res {
            self.close_active_transport();
            if self.is_hub_closed() {
                self.settle_connect_waiters_err(HubError::Closed);
                return;
            }
            let now_ms = self.now_ms();
            let generation = self.engine.generation();
            let plan = self.engine.on_transport_closed(generation, now_ms).ok();
            self.process_engine_outputs();
            self.settle_connect_waiters_err(HubError::Noise(err.clone()));
            self.apply_reconnect_plan(plan, Some(HubError::Noise(err)));
            return;
        }

        let now_ms = self.now_ms();
        for msg in decoded {
            if self.active_transport_gen.is_none() || self.is_hub_closed() {
                break;
            }
            let frame = match msg {
                ChannelMessage::Json(val) => ChannelFrame::Json(val),
                ChannelMessage::Bytes { stream, data } => ChannelFrame::Bytes { stream, data },
            };
            let generation = self.engine.generation();
            let _ = self.engine.on_frame(generation, frame, now_ms);
            self.process_engine_outputs();
        }
    }

    fn handle_control_eof(&mut self, summary: ExitSummary) {
        self.close_active_transport();
        if self.is_hub_closed() {
            self.settle_connect_waiters_err(HubError::Closed);
            return;
        }
        let now_ms = self.now_ms();
        let generation = self.engine.generation();
        let plan = if matches!(
            self.engine.phase(),
            SessionPhase::Connecting { .. } | SessionPhase::Pairing { .. } | SessionPhase::Online
        ) {
            self.engine.on_transport_closed(generation, now_ms).ok()
        } else {
            None
        };
        self.process_engine_outputs();

        let err = self
            .last_closing_reason
            .map(HubError::Closing)
            .or_else(|| self.last_protocol_error.map(HubError::Protocol))
            .unwrap_or_else(|| {
                HubError::Channel(SubprocessChannelError::BootstrapFailed {
                    transport: self.inner.config.transport_kind(),
                    code: summary.code,
                    problem: summary.problem,
                    detail: summary.detail,
                })
            });
        self.settle_connect_waiters_err(err.clone());
        self.apply_reconnect_plan(plan, Some(err));
    }

    fn process_engine_outputs(&mut self) {
        loop {
            if self.is_hub_closed() || self.generation_exhausted {
                break;
            }
            self.flush_engine_outbound();
            let events = self.engine.drain_events();
            if events.is_empty() {
                break;
            }
            for ev in events {
                if self.is_hub_closed() || self.generation_exhausted {
                    break;
                }
                self.handle_session_event(ev);
            }
        }
    }

    fn flush_engine_outbound(&mut self) {
        let frames = self.engine.drain_outbound();
        if frames.is_empty() {
            return;
        }
        // Keepalive `ping`/`pong` (`FramePriority::High`) overtake bulk frames.
        let mut high = Vec::new();
        let mut normal = Vec::new();
        for frame in frames {
            match frame.priority {
                FramePriority::High => high.push(frame.frame),
                FramePriority::Normal => normal.push(frame.frame),
            }
        }
        for frame in high.into_iter().chain(normal.into_iter()) {
            let msg = match frame {
                ChannelFrame::Json(v) => ChannelMessage::Json(v),
                ChannelFrame::Bytes { stream, data } => ChannelMessage::Bytes { stream, data },
            };
            if let Err(err) = self.send_control_message(&msg) {
                self.close_active_transport();
                let now_ms = self.now_ms();
                let generation = self.engine.generation();
                let plan = if matches!(
                    self.engine.phase(),
                    SessionPhase::Connecting { .. }
                        | SessionPhase::Pairing { .. }
                        | SessionPhase::Online
                ) {
                    self.engine.on_transport_closed(generation, now_ms).ok()
                } else {
                    None
                };
                self.settle_connect_waiters_err(err.clone());
                self.apply_reconnect_plan(plan, Some(err));
                break;
            }
        }
    }

    fn send_control_message(&mut self, msg: &ChannelMessage) -> Result<(), HubError> {
        let Some(transport_gen) = self.active_transport_gen else {
            return Err(HubError::NotOnline);
        };
        let Some(channel) = self.active_channel.as_mut() else {
            return Err(HubError::NotOnline);
        };
        let wire = channel.send_framed_bytes(msg)?;
        self.inner.control_driver.send(transport_gen, &wire)?;
        Ok(())
    }

    fn handle_session_event(&mut self, event: SessionEvent) {
        let host_id = self.pinned_host_id.clone();
        match event {
            SessionEvent::Welcomed {
                generation,
                welcome,
                resumed,
            } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    self.trigger_generation_overflow();
                    return;
                };
                if self.is_hub_closed() {
                    self.close_active_transport();
                    self.settle_connect_waiters_err(HubError::Closed);
                    return;
                }
                self.ever_connected = true;
                self.consecutive_failures = 0;
                self.next_reconnect_at = None;
                self.last_closing_reason = None;
                self.last_protocol_error = None;

                let sanitized = sanitize_welcome(welcome);
                let supports_data_lane = sanitized.has_feature(DATA_LANE_FEATURE);
                let terminal_allowed = sanitized.terminal;
                let resolved_host_id = host_id.unwrap_or_default();

                {
                    let mut shared = self
                        .inner
                        .shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if shared.closed {
                        drop(shared);
                        self.close_active_transport();
                        self.settle_connect_waiters_err(HubError::Closed);
                        return;
                    }
                    shared.state = HubState::Online;
                    shared.generation = ext_gen;
                    shared.welcome = Some(sanitized.clone());
                    shared.terminal_allowed = terminal_allowed;
                    shared.supports_data_lane = supports_data_lane;
                    shared.last_error = None;
                }

                if !resumed
                    || self
                        .inner
                        .client_forwards
                        .get(&resolved_host_id, ext_gen)
                        .is_none()
                {
                    let transport: Arc<dyn ForwardTransport> = Arc::new(ControlForwardTransport {
                        host_id: resolved_host_id.clone(),
                        generation: ext_gen,
                        inbox: Arc::clone(&self.inner.inbox),
                        next_stream: Arc::clone(&self.next_stream),
                    });
                    let forwards =
                        Arc::new(ClientForwards::new(ClientForwardsOptions::new(transport)));
                    self.inner
                        .client_forwards
                        .register(&resolved_host_id, ext_gen, forwards);
                }

                let snap = self.inner.snapshot();
                self.inner.emit_event(HubEvent::Connected {
                    generation: ext_gen,
                    host_id: resolved_host_id.clone(),
                    resumed,
                    welcome: sanitized,
                });
                self.inner.emit_event(HubEvent::StateChanged {
                    state: HubState::Online,
                    generation: ext_gen,
                    host_id: Some(resolved_host_id),
                    error: None,
                });
                for waiter in self.connect_waiters.drain(..) {
                    waiter.resolve(Ok(snap.clone()));
                }
            }
            SessionEvent::Response { id, result, .. } => {
                if let Some(waiter) = self.rpc_waiters.remove(&id) {
                    waiter.resolve(Ok(RpcResponse::Json(result)));
                }
            }
            SessionEvent::ResponseWithStreams {
                id,
                result,
                streams,
                ..
            } => {
                if let Some(waiter) = self.rpc_waiters.remove(&id) {
                    waiter.resolve(Ok(RpcResponse::WithStreams { result, streams }));
                }
            }
            SessionEvent::RpcError { id, error, .. } => {
                if let Some(waiter) = self.rpc_waiters.remove(&id) {
                    waiter.resolve(Err(HubError::Rpc(error)));
                }
            }
            SessionEvent::HostEvent { generation, event } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                let Some(hid) = host_id else { return };
                let Some(ev_type) = event.get("type").and_then(Value::as_str) else {
                    return;
                };
                if ev_type.is_empty() || ev_type == "browser.call" {
                    return;
                }
                if ev_type.starts_with("terminal.") {
                    let allowed = self
                        .inner
                        .shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .terminal_allowed;
                    if allowed {
                        self.inner.emit_event(HubEvent::TerminalEvent {
                            generation: ext_gen,
                            host_id: hid,
                            event,
                        });
                    }
                } else {
                    self.inner.emit_event(HubEvent::HostEvent {
                        generation: ext_gen,
                        host_id: hid,
                        event,
                    });
                }
            }
            SessionEvent::HostMessage {
                generation,
                message,
            } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                let Some(hid) = host_id else { return };
                if !self
                    .inner
                    .client_forwards
                    .route_json(&hid, ext_gen, &message)
                {
                    self.inner.emit_event(HubEvent::HostMessage {
                        generation: ext_gen,
                        host_id: hid,
                        message,
                    });
                }
            }
            SessionEvent::UnmatchedBytes {
                generation,
                stream,
                data,
            } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                if let Some(hid) = host_id {
                    let _ = self
                        .inner
                        .client_forwards
                        .route_bytes(&hid, ext_gen, stream, &data);
                }
            }
            SessionEvent::UnmatchedStreamControl {
                generation,
                message,
            } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                if let Some(hid) = host_id {
                    let _ = self
                        .inner
                        .client_forwards
                        .route_json(&hid, ext_gen, &message);
                }
            }
            SessionEvent::AddressesUpdated {
                generation,
                addresses,
            } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                if let Some(hid) = host_id {
                    self.inner.emit_event(HubEvent::AddressesUpdated {
                        generation: ext_gen,
                        host_id: hid,
                        addresses,
                    });
                }
            }
            SessionEvent::DeviceRenamed { generation, name } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                if let Some(hid) = host_id {
                    self.inner.emit_event(HubEvent::DeviceRenamed {
                        generation: ext_gen,
                        host_id: hid,
                        name,
                    });
                }
            }
            SessionEvent::HostRenamed { generation, name } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                if let Some(hid) = host_id {
                    self.inner.emit_event(HubEvent::HostRenamed {
                        generation: ext_gen,
                        host_id: hid,
                        name,
                    });
                }
            }
            SessionEvent::TerminalAccessChanged {
                generation,
                allowed,
            } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                {
                    let mut shared = self
                        .inner
                        .shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if shared.closed {
                        return;
                    }
                    shared.terminal_allowed = allowed;
                }
                if let Some(hid) = host_id {
                    self.inner.emit_event(HubEvent::TerminalAccessChanged {
                        generation: ext_gen,
                        host_id: hid,
                        allowed,
                    });
                }
            }
            SessionEvent::TerminalsRestarted { generation, ids } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                let allowed = self
                    .inner
                    .shared
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .terminal_allowed;
                if allowed && let Some(hid) = host_id {
                    self.inner.emit_event(HubEvent::TerminalsRestarted {
                        generation: ext_gen,
                        host_id: hid,
                        ids,
                    });
                }
            }
            SessionEvent::Resync { generation } => {
                if let Some(ref hid) = host_id {
                    self.inner.data_lane.close_host(hid, "Remote host resync");
                }
                if let Some(ext_gen) = self.map_generation(generation) {
                    self.inner.emit_event(HubEvent::Resync {
                        generation: ext_gen,
                        host_id,
                    });
                }
                if matches!(self.engine.phase(), SessionPhase::Idle)
                    && self.next_attempt_will_overflow()
                {
                    self.trigger_generation_overflow();
                }
            }
            SessionEvent::Pong { generation, rtt_ms } => {
                let Some(ext_gen) = self.map_generation(generation) else {
                    return;
                };
                if let Some(hid) = host_id {
                    self.inner.emit_event(HubEvent::Pong {
                        generation: ext_gen,
                        host_id: hid,
                        rtt_ms,
                    });
                }
            }
            SessionEvent::Closing { generation, reason } => {
                self.last_closing_reason = Some(reason);
                if let Some(ext_gen) = self.map_generation(generation)
                    && let Some(hid) = host_id
                {
                    self.inner.emit_event(HubEvent::Closing {
                        generation: ext_gen,
                        host_id: hid,
                        reason,
                    });
                }
            }
            SessionEvent::ProtocolError { detail, .. } => {
                self.last_protocol_error = Some(detail);
            }
            SessionEvent::KeepaliveTimeout { .. } => {}
            SessionEvent::CloseTransport { generation } => {
                self.close_active_transport();
                if self.engine.generation() == generation
                    && matches!(
                        self.engine.phase(),
                        SessionPhase::Connecting { .. }
                            | SessionPhase::Pairing { .. }
                            | SessionPhase::Online
                    )
                {
                    let now_ms = self.now_ms();
                    let plan = self.engine.on_transport_closed(generation, now_ms).ok();
                    let err = self
                        .last_protocol_error
                        .map(HubError::Protocol)
                        .or_else(|| self.last_closing_reason.map(HubError::Closing))
                        .unwrap_or(HubError::RequestTimeout);
                    self.settle_connect_waiters_err(err.clone());
                    self.apply_reconnect_plan(plan, Some(err));
                } else if !self.connect_waiters.is_empty() {
                    // Welcome timeout already called `on_transport_closed` inside `engine.poll()`.
                    let err = self
                        .last_closing_reason
                        .map(HubError::Closing)
                        .or_else(|| self.last_protocol_error.map(HubError::Protocol))
                        .unwrap_or(HubError::WelcomeTimeout);
                    self.settle_connect_waiters_err(err.clone());
                    self.schedule_reconnect_after_engine_disconnect(Some(err));
                } else {
                    self.schedule_reconnect_after_engine_disconnect(Some(HubError::WelcomeTimeout));
                }
            }
            SessionEvent::Disconnected {
                generation,
                reason,
                resumable,
                ..
            } => {
                if let Some(ref hid) = host_id {
                    self.inner
                        .data_lane
                        .close_host(hid, "Control session disconnected");
                    if resumable {
                        self.inner.client_forwards.drop_host_connections(hid);
                    } else {
                        self.inner.client_forwards.close_host(hid);
                    }
                }
                let mapped_current = self.map_generation(self.engine.generation());
                {
                    let mut shared = self
                        .inner
                        .shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if !shared.closed {
                        shared.welcome = None;
                        shared.terminal_allowed = false;
                        shared.supports_data_lane = false;
                        if let Some(cur) = mapped_current {
                            shared.generation = shared.generation.max(cur);
                        }
                    }
                }
                if let Some(ext_gen) = self.map_generation(generation) {
                    self.inner.emit_event(HubEvent::Disconnected {
                        generation: ext_gen,
                        host_id,
                        reason,
                        resumable,
                    });
                }
            }
            SessionEvent::SessionLost { generation } => {
                if let Some(ref hid) = host_id {
                    self.inner.data_lane.close_host(hid, "Host session lost");
                    self.inner.client_forwards.close_host(hid);
                }
                let mapped_current = self.map_generation(self.engine.generation());
                {
                    let mut shared = self
                        .inner
                        .shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if !shared.closed {
                        if let Some(cur) = mapped_current {
                            shared.generation = shared.generation.max(cur);
                        }
                        shared.welcome = None;
                        shared.terminal_allowed = false;
                        shared.supports_data_lane = false;
                    }
                }
                if let Some(ext_gen) = self.map_generation(generation) {
                    self.inner.emit_event(HubEvent::Closed {
                        generation: ext_gen,
                        host_id,
                    });
                }
            }
            SessionEvent::DiscoveryNonce { .. }
            | SessionEvent::PreAdoptResponse { .. }
            | SessionEvent::PreAdoptError { .. }
            | SessionEvent::RelayMoved { .. }
            | SessionEvent::RelayRegions { .. }
            | SessionEvent::RelayOwn { .. }
            | SessionEvent::StandbyReady { .. }
            | SessionEvent::P2pSignal { .. }
            | SessionEvent::EarlyPathCompare { .. }
            | SessionEvent::DataLane(_) => {}
        }
    }

    fn handle_attempt_failure(&mut self, err: HubError) {
        if self.is_hub_closed() {
            self.settle_connect_waiters_err(HubError::Closed);
            return;
        }
        self.settle_connect_waiters_err(err.clone());
        let fatal = matches!(
            err,
            HubError::UnsupportedCredential(_)
                | HubError::InvalidConfig(_)
                | HubError::HostKeyMismatch
                | HubError::UnauthenticatedHost(_)
                | HubError::Cancelled
                | HubError::Closed
        );
        let should_retry = !fatal
            && !self.user_disconnected
            && !self.has_pending_disconnect()
            && !self.is_hub_closed()
            && self.inner.config.reconnect.auto_reconnect
            && (self.ever_connected || self.background_reconnect);

        if should_retry {
            if self.next_attempt_will_overflow() {
                self.trigger_generation_overflow();
                return;
            }
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            let delay = self
                .inner
                .config
                .reconnect
                .delay_for_failure(self.consecutive_failures);
            self.next_reconnect_at = Some(Instant::now() + delay);
            self.set_state(HubState::Reconnecting, Some(err.to_sanitized()));
        } else {
            let next_state = if self.is_hub_closed() {
                HubState::Closed
            } else if matches!(err, HubError::HostKeyMismatch) {
                HubState::Stopped
            } else {
                HubState::Disconnected
            };
            self.set_state(next_state, Some(err.to_sanitized()));
        }
    }

    fn apply_reconnect_plan(&mut self, plan: Option<ReconnectPlan>, err: Option<HubError>) {
        let Some(plan) = plan else {
            return;
        };
        if self.is_hub_closed()
            || self.user_disconnected
            || self.has_pending_disconnect()
            || self.generation_exhausted
        {
            return;
        }
        let allow_auto = self.inner.config.reconnect.auto_reconnect
            && (self.ever_connected || self.background_reconnect);
        let sanitized = err.as_ref().map(HubError::to_sanitized);

        match plan {
            ReconnectPlan::ResumeWithin { generation, .. } => {
                if self.map_generation(generation).is_none() {
                    self.trigger_generation_overflow();
                    return;
                }
                if allow_auto {
                    self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                    let delay = self
                        .inner
                        .config
                        .reconnect
                        .delay_for_failure(self.consecutive_failures);
                    self.next_reconnect_at = Some(Instant::now() + delay);
                    self.set_state(HubState::Reconnecting, sanitized);
                } else {
                    self.set_state(HubState::Disconnected, sanitized);
                }
            }
            ReconnectPlan::FreshReconnect { .. } => {
                if allow_auto {
                    if self.next_attempt_will_overflow() {
                        self.trigger_generation_overflow();
                        return;
                    }
                    self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                    let delay = self
                        .inner
                        .config
                        .reconnect
                        .delay_for_failure(self.consecutive_failures);
                    self.next_reconnect_at = Some(Instant::now() + delay);
                    self.set_state(HubState::Reconnecting, sanitized);
                } else {
                    self.set_state(HubState::Disconnected, sanitized);
                }
            }
            ReconnectPlan::RetryAfter { reason, delay_ms } => {
                let err_info = Some(HubError::Closing(reason).to_sanitized());
                if allow_auto {
                    if self.next_attempt_will_overflow() {
                        self.trigger_generation_overflow();
                        return;
                    }
                    self.next_reconnect_at = Some(Instant::now() + Duration::from_millis(delay_ms));
                    self.set_state(HubState::Reconnecting, err_info);
                } else {
                    self.set_state(HubState::Stopped, err_info);
                }
            }
            ReconnectPlan::Stopped { reason } => {
                self.next_reconnect_at = None;
                self.set_state(
                    HubState::Stopped,
                    Some(HubError::Closing(reason).to_sanitized()),
                );
            }
        }
    }

    fn trigger_generation_overflow(&mut self) {
        self.generation_exhausted = true;
        self.background_reconnect = false;
        self.next_reconnect_at = None;
        self.inner.cancel_inflight_attempt();
        self.close_active_transport();
        self.engine.disconnect();
        let _ = self.engine.drain_outbound();
        let _ = self.engine.drain_events();
        if let Some(ref hid) = self.pinned_host_id {
            self.inner
                .data_lane
                .close_host(hid, "Host session generation overflow");
            self.inner.client_forwards.close_host(hid);
        }
        let err = HubError::Protocol("generation_overflow");
        self.settle_connect_waiters_err(err.clone());
        for (_, waiter) in self.rpc_waiters.drain() {
            waiter.resolve(Err(err.clone()));
        }
        let sanitized = err.to_sanitized();
        let (generation, host_id, emit) = {
            let mut shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            shared.generation_exhausted = true;
            if shared.closed {
                return;
            }
            shared.welcome = None;
            shared.terminal_allowed = false;
            shared.supports_data_lane = false;
            let changed =
                shared.state != HubState::Stopped || shared.last_error.as_ref() != Some(&sanitized);
            shared.state = HubState::Stopped;
            shared.last_error = Some(sanitized.clone());
            (shared.generation, shared.host_id.clone(), changed)
        };
        if emit {
            self.inner.emit_event(HubEvent::StateChanged {
                state: HubState::Stopped,
                generation,
                host_id,
                error: Some(sanitized),
            });
        }
    }

    fn schedule_reconnect_after_engine_disconnect(&mut self, err: Option<HubError>) {
        let plan = match self.engine.phase() {
            SessionPhase::Detached {
                resume_expires_at_ms,
                ..
            } => Some(ReconnectPlan::ResumeWithin {
                generation: self.engine.generation(),
                resume_expires_at_ms,
            }),
            SessionPhase::Stopped { reason } => Some(ReconnectPlan::Stopped { reason }),
            SessionPhase::Idle => Some(ReconnectPlan::FreshReconnect {
                reason: self.last_closing_reason,
            }),
            _ => None,
        };
        self.apply_reconnect_plan(plan, err);
    }

    fn handle_user_disconnect(&mut self) {
        self.seen_disconnect_epoch = self.inner.disconnect_epoch.load(Ordering::Acquire);
        self.user_disconnected = true;
        self.next_reconnect_at = None;
        self.consecutive_failures = 0;
        self.inner.cancel_inflight_attempt();
        self.close_active_transport();
        self.engine.disconnect();
        self.process_engine_outputs();
        if let Some(ref hid) = self.pinned_host_id {
            self.inner.data_lane.close_host(hid, "Disconnected by user");
            self.inner.client_forwards.close_host(hid);
        }
        self.settle_connect_waiters_err(HubError::Cancelled);
        self.set_state(HubState::Disconnected, None);
    }

    fn close_active_transport(&mut self) {
        if let Some(reader) = self.active_reader.take() {
            reader.stop.store(true, Ordering::Release);
            if let Some(tgen) = self.active_transport_gen.take() {
                let _ = self.inner.control_driver.close(tgen);
            }
            if reader.handle.thread().id() != thread::current().id() {
                let _ = reader.handle.join();
            }
        } else if let Some(tgen) = self.active_transport_gen.take() {
            let _ = self.inner.control_driver.close(tgen);
        }
        if let Some(mut ch) = self.active_channel.take() {
            ch.close();
        }
    }

    fn clear_attempt_cancel(&self) {
        let mut slot = self
            .inner
            .active_attempt_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = None;
    }

    fn settle_connect_waiters_err(&mut self, err: HubError) {
        for waiter in self.connect_waiters.drain(..) {
            waiter.resolve(Err(err.clone()));
        }
    }

    fn set_state(&self, state: HubState, error: Option<SanitizedError>) {
        let mapped = self.map_generation(self.engine.generation());
        let (generation, host_id, emit) = {
            let mut shared = self
                .inner
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if shared.closed {
                return;
            }
            let changed = shared.state != state || shared.last_error != error;
            shared.state = state;
            shared.last_error = error.clone();
            if let Some(ext_gen) = mapped {
                shared.generation = shared.generation.max(ext_gen);
            }
            (shared.generation, shared.host_id.clone(), changed)
        };
        if emit {
            self.inner.emit_event(HubEvent::StateChanged {
                state,
                generation,
                host_id,
                error,
            });
        }
    }

    fn shutdown_runtime(&mut self) {
        self.user_disconnected = true;
        self.next_reconnect_at = None;
        self.close_active_transport();
        self.engine.disconnect();
        let _ = self.engine.drain_outbound();
        let _ = self.engine.drain_events();
        self.settle_connect_waiters_err(HubError::Closed);
        for (_, waiter) in self.rpc_waiters.drain() {
            waiter.resolve(Err(HubError::Closed));
        }
        resolve_drained_inbox_closed(&self.inner.inbox);
        self.inner.data_lane.close_all("Host hub closed");
        self.inner.client_forwards.close_all();
    }
}

fn run_worker(inner: Arc<HubInner>) {
    WorkerRuntime::new(inner).run();
}

fn run_control_reader(
    driver: Arc<dyn ByteChannelDriver>,
    transport_gen: u64,
    stop: Arc<AtomicBool>,
    inbox: Arc<WorkerInbox>,
) {
    while !stop.load(Ordering::Acquire) {
        match driver.recv(transport_gen, READER_POLL_SLICE) {
            Ok(RecvEvent::Data(bytes)) => {
                if !bytes.is_empty()
                    && !inbox.push(WorkerInput::ControlBytes {
                        transport_gen,
                        bytes,
                    })
                {
                    break;
                }
            }
            Ok(RecvEvent::Timeout) => {}
            Ok(RecvEvent::Eof(summary)) => {
                let _ = inbox.push(WorkerInput::ControlEof {
                    transport_gen,
                    summary,
                });
                break;
            }
            Err(err) => {
                let _ = inbox.push(WorkerInput::ControlEof {
                    transport_gen,
                    summary: ExitSummary {
                        code: None,
                        problem: None,
                        detail: err.code().to_owned(),
                    },
                });
                break;
            }
        }
    }
}

fn is_port_refused_error(err: &SubprocessChannelError) -> bool {
    matches!(
        err,
        SubprocessChannelError::DaemonNotRunning { .. }
            | SubprocessChannelError::BootstrapFailed {
                problem: Some(
                    TransportProblem::Ssh(SshProblem::Refused)
                        | TransportProblem::Wsl(WslProblem::Refused)
                ),
                ..
            }
    )
}
