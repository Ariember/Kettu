//! Generation-scoped Data Lane multiplexer and frame router (`StreamMux` initiator side).
//!
//! Adheres strictly to the existing wire protocol in:
//! - `src/shared/remote/data-lane.ts`
//! - `src/shared/remote/stream-mux.ts`
//! - `src/shared/remote/channel.ts`
//!
//! No new wire messages or fields are introduced. Every stream enforces independent
//! per-stream send credit backpressure, receive window bounds, TCP-style half-close,
//! cooperative cancellation, and strict `(host_id, generation)` isolation.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::validate::{
    MAX_ERROR_MESSAGE_CHARS, PortError, is_known_port_error_code, parse_json_u64,
};

/// Default per-stream receive window (512 KiB), matching `DEFAULT_STREAM_WINDOW_BYTES`.
pub const DEFAULT_STREAM_WINDOW_BYTES: usize = 512 * 1024;
/// Maximum per-stream negotiated or granted window (2 MiB), matching `MAX_STREAM_WINDOW_BYTES`.
pub const MAX_STREAM_WINDOW_BYTES: usize = 2 * 1024 * 1024;
/// Maximum concurrent active/pending logical streams per connection (`MAX_LANE_STREAMS`).
pub const MAX_LANE_STREAMS: usize = 128;
/// Maximum serialized UTF-8 bytes for `lane.open.meta` (`MAX_LANE_META_BYTES`).
pub const MAX_LANE_META_BYTES: usize = 16 * 1024;
/// Maximum binary payload per Data Lane frame (`BYTES_PER_FRAME = 65535 - 16 - 3 - 4`).
pub const BYTES_PER_FRAME: usize = 65_512;
/// Default timeout waiting for peer `lane.ack` (`DEFAULT_OPEN_TIMEOUT_MS`).
pub const DEFAULT_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// Cooperative cancellation token that wakes blocking waiters immediately via registered callbacks.
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelInner>,
}

#[derive(Default)]
struct CancelInner {
    state: Mutex<CancelState>,
    cv: Condvar,
    next_listener_id: AtomicU64,
}

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    reason: Option<String>,
    listeners: HashMap<u64, Box<dyn FnOnce() + Send>>,
}

/// RAII guard that removes a registered wake callback when dropped.
pub struct CancelListenerGuard {
    inner: Arc<CancelInner>,
    id: Option<u64>,
}

impl Drop for CancelListenerGuard {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.listeners.remove(&id);
        }
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled
    }

    pub fn reason(&self) -> Option<String> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reason
            .clone()
    }

    pub fn cancel(&self, reason: impl Into<String>) {
        let listeners = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.cancelled {
                return;
            }
            state.cancelled = true;
            state.reason = Some(reason.into());
            let drained: Vec<Box<dyn FnOnce() + Send>> =
                state.listeners.drain().map(|(_, f)| f).collect();
            self.inner.cv.notify_all();
            drained
        };
        for wake in listeners {
            wake();
        }
    }

    /// Registers a one-shot wake callback. Runs immediately if already cancelled.
    pub fn on_cancel<F>(&self, wake: F) -> CancelListenerGuard
    where
        F: FnOnce() + Send + 'static,
    {
        let already = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.cancelled {
                true
            } else {
                let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
                state.listeners.insert(id, Box::new(wake));
                return CancelListenerGuard {
                    inner: Arc::clone(&self.inner),
                    id: Some(id),
                };
            }
        };
        if already {
            wake();
        }
        CancelListenerGuard {
            inner: Arc::clone(&self.inner),
            id: None,
        }
    }
}

/// Logical Data Lane core service name (`CoreLaneService`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreLaneService {
    Forward,
    Ports,
    Inbox,
    Sync,
    FileTransfer,
}

impl CoreLaneService {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Ports => "ports",
            Self::Inbox => "inbox",
            Self::Sync => "sync",
            Self::FileTransfer => "file-transfer",
        }
    }
}

/// Logical Data Lane target (`LaneTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaneTarget {
    Core(CoreLaneService),
    DesktopControl,
    DesktopVideo,
}

impl LaneTarget {
    pub const fn core_forward() -> Self {
        Self::Core(CoreLaneService::Forward)
    }

    pub const fn core_ports() -> Self {
        Self::Core(CoreLaneService::Ports)
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Core(service) => json!({ "kind": "core", "service": service.as_str() }),
            Self::DesktopControl | Self::DesktopVideo => json!({
                "kind":"plugin","pluginId":"sh.kettu.remote-desktop",
                "channel":if matches!(self,Self::DesktopControl) {"rd/control"} else {"rd/video"}
            }),
        }
    }
}

/// Single frame sent over an existing generation-scoped RemoteHub channel.
#[derive(Clone, Debug, PartialEq)]
pub enum OutboundFrame {
    Json(Value),
    Bytes { stream: u32, data: Vec<u8> },
}

/// Frame tagged with its destination `(host_id, generation)` for channel-based broker wiring.
#[derive(Clone, Debug, PartialEq)]
pub struct RoutedFrame {
    pub host_id: String,
    pub generation: u64,
    pub frame: OutboundFrame,
}

/// Broker-owned transport sink used by native tunnels to emit wire frames.
pub trait FrameTransport: Send + Sync + 'static {
    fn send(&self, host_id: &str, generation: u64, frame: OutboundFrame) -> Result<(), PortError>;
}

/// Direct callback adapter implementing [`FrameTransport`].
pub struct CallbackFrameTransport<F> {
    send_fn: F,
}

impl<F> CallbackFrameTransport<F>
where
    F: Fn(&str, u64, OutboundFrame) -> Result<(), PortError> + Send + Sync + 'static,
{
    pub fn new(send_fn: F) -> Self {
        Self { send_fn }
    }
}

impl<F> FrameTransport for CallbackFrameTransport<F>
where
    F: Fn(&str, u64, OutboundFrame) -> Result<(), PortError> + Send + Sync + 'static,
{
    fn send(&self, host_id: &str, generation: u64, frame: OutboundFrame) -> Result<(), PortError> {
        (self.send_fn)(host_id, generation, frame)
    }
}

/// Bounded channel adapter implementing [`FrameTransport`].
pub struct BoundedChannelFrameTransport {
    tx: SyncSender<RoutedFrame>,
}

impl BoundedChannelFrameTransport {
    pub fn new(tx: SyncSender<RoutedFrame>) -> Self {
        Self { tx }
    }
}

impl FrameTransport for BoundedChannelFrameTransport {
    fn send(&self, host_id: &str, generation: u64, frame: OutboundFrame) -> Result<(), PortError> {
        self.tx
            .send(RoutedFrame {
                host_id: host_id.to_string(),
                generation,
                frame,
            })
            .map_err(|_| PortError::new("unavailable", "Remote transport channel closed"))
    }
}

/// Unbounded channel adapter implementing [`FrameTransport`].
pub struct ChannelFrameTransport {
    tx: Mutex<Sender<RoutedFrame>>,
}

impl ChannelFrameTransport {
    pub fn new(tx: Sender<RoutedFrame>) -> Self {
        Self { tx: Mutex::new(tx) }
    }
}

impl FrameTransport for ChannelFrameTransport {
    fn send(&self, host_id: &str, generation: u64, frame: OutboundFrame) -> Result<(), PortError> {
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        tx.send(RoutedFrame {
            host_id: host_id.to_string(),
            generation,
            frame,
        })
        .map_err(|_| PortError::new("unavailable", "Remote transport channel closed"))
    }
}

/// Options for opening a Data Lane stream (`OpenStreamOptions`).
#[derive(Clone, Default)]
pub struct OpenStreamOptions {
    pub init_window: Option<usize>,
    pub timeout: Option<Duration>,
    pub cancel: Option<CancelToken>,
}

/// Event yielded by [`MuxStreamHandle::recv_next`].
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    Data(Vec<u8>),
    End,
    Closed(Option<PortError>),
}

/// Key identifying a specific host connection generation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostGeneration {
    pub host_id: String,
    pub generation: u64,
}

impl HostGeneration {
    pub fn new(host_id: impl Into<String>, generation: u64) -> Self {
        Self {
            host_id: host_id.into(),
            generation,
        }
    }
}

/// Handle to one active bidirectional multiplexed Data Lane stream.
pub struct MuxStreamHandle {
    id: u32,
    host_id: String,
    generation: u64,
    max_frame_bytes: usize,
    credit_threshold: usize,
    transport: Arc<dyn FrameTransport>,
    on_closed: Arc<dyn Fn(u32) + Send + Sync>,
    write_lock: Mutex<()>,
    state: Mutex<StreamState>,
    credit_cv: Condvar,
    recv_cv: Condvar,
}

impl std::fmt::Debug for MuxStreamHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MuxStreamHandle")
            .field("id", &self.id)
            .field("host_id", &self.host_id)
            .field("generation", &self.generation)
            .finish()
    }
}

struct StreamState {
    send_credit: usize,
    receive_window: usize,
    recv_in_flight: usize,
    unacked_consumed: usize,
    local_ended: bool,
    local_end_sent: bool,
    remote_ended: bool,
    end_delivered: bool,
    closed: bool,
    close_error: Option<PortError>,
    incoming: VecDeque<Vec<u8>>,
}

impl MuxStreamHandle {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u32,
        host_id: String,
        generation: u64,
        initial_send_credit: usize,
        initial_receive_window: usize,
        max_frame_bytes: usize,
        transport: Arc<dyn FrameTransport>,
        on_closed: Arc<dyn Fn(u32) + Send + Sync>,
    ) -> Self {
        let credit_threshold = (initial_receive_window / 4).max(1);
        Self {
            id,
            host_id,
            generation,
            max_frame_bytes: max_frame_bytes.clamp(1, BYTES_PER_FRAME),
            credit_threshold,
            transport,
            on_closed,
            write_lock: Mutex::new(()),
            state: Mutex::new(StreamState {
                send_credit: initial_send_credit,
                receive_window: initial_receive_window,
                recv_in_flight: 0,
                unacked_consumed: 0,
                local_ended: false,
                local_end_sent: false,
                remote_ended: false,
                end_delivered: false,
                closed: false,
                close_error: None,
                incoming: VecDeque::new(),
            }),
            credit_cv: Condvar::new(),
            recv_cv: Condvar::new(),
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn send_credit(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send_credit
    }

    pub fn receive_window(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .receive_window
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    pub fn local_ended(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .local_ended
    }

    pub fn remote_ended(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remote_ended
    }

    /// Writes bytes with strict per-stream credit backpressure and framing <= `BYTES_PER_FRAME`.
    pub fn write(
        self: &Arc<Self>,
        data: &[u8],
        cancel: Option<&CancelToken>,
    ) -> Result<(), PortError> {
        if data.is_empty() {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err(state.close_error.clone().unwrap_or_else(|| {
                    PortError::new("unavailable", format!("Stream {} is closed", self.id))
                }));
            }
            if state.local_ended {
                return Err(PortError::new(
                    "invalid_params",
                    format!("Stream {} has already ended locally", self.id),
                ));
            }
            return Ok(());
        }

        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _cancel_guard = cancel.map(|token| {
            let this = Arc::clone(self);
            token.on_cancel(move || {
                // Acquire and release state lock before notifying so waiting threads never miss
                // the transition from cancelled=false to cancelled=true.
                let _guard = this.state.lock().unwrap_or_else(|e| e.into_inner());
                this.credit_cv.notify_all();
            })
        });

        let mut offset = 0usize;
        while offset < data.len() {
            let chunk_len = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if state.closed {
                        return Err(state.close_error.clone().unwrap_or_else(|| {
                            PortError::new("unavailable", format!("Stream {} is closed", self.id))
                        }));
                    }
                    if state.local_ended {
                        return Err(PortError::new(
                            "invalid_params",
                            format!("Stream {} has already ended locally", self.id),
                        ));
                    }
                    if let Some(token) = cancel
                        && token.is_cancelled()
                    {
                        return Err(PortError::new(
                            "unavailable",
                            token
                                .reason()
                                .unwrap_or_else(|| "Stream write cancelled".to_string()),
                        ));
                    }
                    if state.send_credit > 0 {
                        let take = (data.len() - offset)
                            .min(state.send_credit)
                            .min(self.max_frame_bytes);
                        state.send_credit -= take;
                        break take;
                    }
                    state = self
                        .credit_cv
                        .wait(state)
                        .unwrap_or_else(|e| e.into_inner());
                }
            };

            let slice = data[offset..offset + chunk_len].to_vec();
            offset += chunk_len;
            if let Err(err) = self.transport.send(
                &self.host_id,
                self.generation,
                OutboundFrame::Bytes {
                    stream: self.id,
                    data: slice,
                },
            ) {
                self.finalize(Some(err.clone()), false);
                return Err(err);
            }
        }
        Ok(())
    }

    /// Performs TCP-style send-direction half-close by emitting `stream.end`.
    pub fn end(&self) -> Result<(), PortError> {
        let _write_guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || state.local_ended {
                return Ok(());
            }
            state.local_ended = true;
        }
        let msg = json!({
            "type": "stream.end",
            "stream": self.id,
        });
        if let Err(err) =
            self.transport
                .send(&self.host_id, self.generation, OutboundFrame::Json(msg))
        {
            self.finalize(Some(err.clone()), false);
            return Err(err);
        }
        let should_finalize = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.local_end_sent = true;
            !state.closed && state.remote_ended
        };
        if should_finalize {
            self.finalize(None, true);
        }
        Ok(())
    }

    /// Immediately cancels the stream in both directions and emits `stream.cancel`.
    pub fn cancel(&self, error: Option<PortError>) {
        if !self.finalize(error.clone(), false) {
            return;
        }
        let msg = match error {
            Some(err) => json!({
                "type": "stream.cancel",
                "stream": self.id,
                "error": err,
            }),
            None => json!({
                "type": "stream.cancel",
                "stream": self.id,
            }),
        };
        let _ = self
            .transport
            .send(&self.host_id, self.generation, OutboundFrame::Json(msg));
    }

    /// Blocks until the next incoming chunk, remote EOF, stream close, deadline, or cancellation.
    pub fn recv_next(
        self: &Arc<Self>,
        timeout: Option<Duration>,
        cancel: Option<&CancelToken>,
    ) -> Result<StreamEvent, PortError> {
        let _cancel_guard = cancel.map(|token| {
            let this = Arc::clone(self);
            token.on_cancel(move || {
                let _guard = this.state.lock().unwrap_or_else(|e| e.into_inner());
                this.recv_cv.notify_all();
            })
        });
        let deadline = timeout.map(|d| Instant::now() + d);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(chunk) = state.incoming.pop_front() {
                return Ok(StreamEvent::Data(chunk));
            }
            if state.remote_ended && !state.end_delivered {
                state.end_delivered = true;
                return Ok(StreamEvent::End);
            }
            if state.closed {
                return Ok(StreamEvent::Closed(state.close_error.clone()));
            }
            if let Some(token) = cancel
                && token.is_cancelled()
            {
                return Err(PortError::new(
                    "unavailable",
                    token
                        .reason()
                        .unwrap_or_else(|| "Stream read cancelled".to_string()),
                ));
            }
            match deadline {
                Some(limit) => {
                    let now = Instant::now();
                    if now >= limit {
                        return Err(PortError::new("timeout", "Timed out reading from stream"));
                    }
                    let (next, _) = self
                        .recv_cv
                        .wait_timeout(state, limit - now)
                        .unwrap_or_else(|e| e.into_inner());
                    state = next;
                }
                None => {
                    state = self.recv_cv.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }

    /// Reports consumed incoming bytes and batches `lane.credit` updates at the 25% threshold.
    pub fn consume(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let add_bytes = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || state.remote_ended {
                return;
            }
            let remaining_unclaimed = state.recv_in_flight.saturating_sub(state.unacked_consumed);
            let accepted = bytes.min(remaining_unclaimed);
            if accepted == 0 {
                return;
            }
            state.unacked_consumed += accepted;
            if state.unacked_consumed >= self.credit_threshold {
                let grant = state.unacked_consumed;
                state.unacked_consumed = 0;
                state.recv_in_flight = state.recv_in_flight.saturating_sub(grant);
                Some(grant)
            } else {
                None
            }
        };
        if let Some(grant) = add_bytes {
            let msg = json!({
                "type": "lane.credit",
                "stream": self.id,
                "addBytes": grant,
            });
            let _ = self
                .transport
                .send(&self.host_id, self.generation, OutboundFrame::Json(msg));
        }
    }

    fn apply_remote_credit(&self, add_bytes: usize) {
        let exceeded = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            match state.send_credit.checked_add(add_bytes) {
                Some(next) if next <= MAX_STREAM_WINDOW_BYTES => {
                    state.send_credit = next;
                    self.credit_cv.notify_all();
                    false
                }
                _ => true,
            }
        };
        if exceeded {
            self.cancel(Some(PortError::new(
                "invalid_params",
                format!(
                    "Peer granted credit exceeding maximum window on stream {}",
                    self.id
                ),
            )));
        }
    }

    fn deliver_bytes(&self, data: &[u8]) {
        let violation = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            if state.remote_ended {
                Some(PortError::new(
                    "invalid_params",
                    format!("Received bytes after stream.end on stream {}", self.id),
                ))
            } else if state
                .recv_in_flight
                .checked_add(data.len())
                .is_none_or(|n| n > state.receive_window)
            {
                Some(PortError::new(
                    "invalid_params",
                    format!("Peer exceeded receive window on stream {}", self.id),
                ))
            } else {
                state.recv_in_flight += data.len();
                if !data.is_empty() {
                    state.incoming.push_back(data.to_vec());
                    self.recv_cv.notify_all();
                }
                None
            }
        };
        if let Some(err) = violation {
            self.cancel(Some(err));
        }
    }

    fn deliver_remote_end(&self) {
        let should_finalize = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed || state.remote_ended {
                return;
            }
            state.remote_ended = true;
            self.recv_cv.notify_all();
            state.local_end_sent
        };
        if should_finalize {
            self.finalize(None, true);
        }
    }

    fn deliver_cancel(&self, error: Option<PortError>) {
        self.finalize(error, false);
    }

    fn finalize(&self, error: Option<PortError>, preserve_pending: bool) -> bool {
        let transitioned = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                if !preserve_pending || error.is_some() {
                    state.incoming.clear();
                }
                return false;
            }
            state.closed = true;
            state.close_error = error;
            if !preserve_pending || state.close_error.is_some() {
                state.incoming.clear();
            }
            self.credit_cv.notify_all();
            self.recv_cv.notify_all();
            true
        };
        if transitioned {
            (self.on_closed)(self.id);
        }
        transitioned
    }
}

struct PendingOpen {
    local_window: usize,
    result: Option<Result<Arc<MuxStreamHandle>, PortError>>,
}

struct MuxInstance {
    host_id: String,
    generation: u64,
    default_window_bytes: usize,
    max_streams: usize,
    max_frame_bytes: usize,
    transport: Arc<dyn FrameTransport>,
    state: Mutex<MuxState>,
    ack_cv: Condvar,
}

struct MuxState {
    closed: bool,
    close_error: Option<PortError>,
    next_stream_id: u64,
    streams: HashMap<u32, Arc<MuxStreamHandle>>,
    pending_opens: HashMap<u32, PendingOpen>,
}

impl MuxInstance {
    fn new(
        host_id: String,
        generation: u64,
        transport: Arc<dyn FrameTransport>,
        default_window_bytes: usize,
        max_streams: usize,
        max_frame_bytes: usize,
    ) -> Self {
        Self {
            host_id,
            generation,
            default_window_bytes: default_window_bytes.clamp(1, MAX_STREAM_WINDOW_BYTES),
            max_streams: max_streams.max(1),
            max_frame_bytes: max_frame_bytes.clamp(1, BYTES_PER_FRAME),
            transport,
            state: Mutex::new(MuxState {
                closed: false,
                close_error: None,
                next_stream_id: 1,
                streams: HashMap::new(),
                pending_opens: HashMap::new(),
            }),
            ack_cv: Condvar::new(),
        }
    }

    fn active_count(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.streams.len() + state.pending_opens.len()
    }

    fn open_stream(
        self: &Arc<Self>,
        target: LaneTarget,
        meta: Option<Map<String, Value>>,
        options: OpenStreamOptions,
    ) -> Result<Arc<MuxStreamHandle>, PortError> {
        let init_window = options.init_window.unwrap_or(self.default_window_bytes);
        if !(1..=MAX_STREAM_WINDOW_BYTES).contains(&init_window) {
            return Err(PortError::new(
                "invalid_params",
                "Invalid stream window size",
            ));
        }
        if let Some(token) = &options.cancel
            && token.is_cancelled()
        {
            return Err(PortError::new(
                "unavailable",
                token
                    .reason()
                    .unwrap_or_else(|| "Stream open cancelled".to_string()),
            ));
        }

        let cleaned_meta = sanitize_lane_meta(meta)?;
        let stream_id = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err(state
                    .close_error
                    .clone()
                    .unwrap_or_else(|| PortError::new("unavailable", "Data lane is closed")));
            }
            if state.streams.len() + state.pending_opens.len() >= self.max_streams {
                return Err(PortError::new(
                    "busy",
                    "Data lane reached maximum concurrent streams",
                ));
            }
            if state.next_stream_id > u32::MAX as u64 {
                return Err(PortError::new(
                    "unavailable",
                    "Data lane stream ids exhausted",
                ));
            }
            let id = state.next_stream_id as u32;
            state.next_stream_id += 2;
            state.pending_opens.insert(
                id,
                PendingOpen {
                    local_window: init_window,
                    result: None,
                },
            );
            id
        };

        let mut open_obj = Map::new();
        open_obj.insert("type".to_string(), Value::String("lane.open".to_string()));
        open_obj.insert("stream".to_string(), json!(stream_id));
        open_obj.insert("target".to_string(), target.to_json());
        open_obj.insert("initWindow".to_string(), json!(init_window));
        if let Some(m) = cleaned_meta {
            open_obj.insert("meta".to_string(), Value::Object(m));
        }

        if let Err(send_err) = self.transport.send(
            &self.host_id,
            self.generation,
            OutboundFrame::Json(Value::Object(open_obj)),
        ) {
            let orphan = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.pending_opens.remove(&stream_id);
                state.streams.remove(&stream_id)
            };
            if let Some(stream) = orphan {
                stream.cancel(Some(PortError::new(
                    "unavailable",
                    send_err.message.clone(),
                )));
            }
            return Err(send_err);
        }

        let _cancel_guard = options.cancel.as_ref().map(|token| {
            let this = Arc::clone(self);
            token.on_cancel(move || {
                let _guard = this.state.lock().unwrap_or_else(|e| e.into_inner());
                this.ack_cv.notify_all();
            })
        });

        let timeout = options.timeout.unwrap_or(DEFAULT_OPEN_TIMEOUT);
        let deadline = Instant::now() + timeout;

        enum WaitOutcome {
            Settled(Result<Arc<MuxStreamHandle>, PortError>),
            Cancelled(String),
            TimedOut,
        }

        let outcome = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(pending) = state.pending_opens.get_mut(&stream_id)
                    && let Some(res) = pending.result.take()
                {
                    state.pending_opens.remove(&stream_id);
                    break WaitOutcome::Settled(res);
                }
                if !state.pending_opens.contains_key(&stream_id) {
                    let err = state.close_error.clone().unwrap_or_else(|| {
                        PortError::new("unavailable", "Data lane closed while opening stream")
                    });
                    break WaitOutcome::Settled(Err(err));
                }
                if let Some(token) = &options.cancel
                    && token.is_cancelled()
                {
                    state.pending_opens.remove(&stream_id);
                    break WaitOutcome::Cancelled(
                        token
                            .reason()
                            .unwrap_or_else(|| "Stream open cancelled".to_string()),
                    );
                }
                let now = Instant::now();
                if now >= deadline {
                    state.pending_opens.remove(&stream_id);
                    break WaitOutcome::TimedOut;
                }
                let (next, _) = self
                    .ack_cv
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|e| e.into_inner());
                state = next;
            }
        };

        match outcome {
            WaitOutcome::Settled(res) => res,
            WaitOutcome::Cancelled(reason) => {
                let _ = self.transport.send(
                    &self.host_id,
                    self.generation,
                    OutboundFrame::Json(json!({
                        "type": "stream.cancel",
                        "stream": stream_id,
                    })),
                );
                Err(PortError::new("unavailable", reason))
            }
            WaitOutcome::TimedOut => {
                let _ = self.transport.send(
                    &self.host_id,
                    self.generation,
                    OutboundFrame::Json(json!({
                        "type": "stream.cancel",
                        "stream": stream_id,
                        "error": {
                            "code": "timeout",
                            "message": "Timed out waiting for lane.ack",
                        }
                    })),
                );
                Err(PortError::new("timeout", "Timed out waiting for lane.ack"))
            }
        }
    }

    fn handle_json(self: &Arc<Self>, value: &Value) -> bool {
        let Some(obj) = value.as_object() else {
            return false;
        };
        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            return false;
        };
        let Some(stream_id) = parse_lane_stream_id(obj.get("stream")) else {
            return false;
        };

        match msg_type {
            "lane.ack" => {
                let Some(ok) = obj.get("ok").and_then(Value::as_bool) else {
                    return false;
                };
                if ok {
                    let Some(peer_window) = parse_lane_window(obj.get("initWindow")) else {
                        return false;
                    };
                    if obj.contains_key("error") {
                        return false;
                    }
                    self.handle_lane_ack(stream_id, Ok(peer_window));
                    true
                } else {
                    if obj.contains_key("initWindow") {
                        return false;
                    }
                    let err = match obj.get("error") {
                        None => {
                            PortError::new("unavailable", format!("Stream {stream_id} rejected"))
                        }
                        Some(raw_err) => match parse_lane_error(raw_err) {
                            Some(parsed) => parsed,
                            None => return false,
                        },
                    };
                    self.handle_lane_ack(stream_id, Err(err));
                    true
                }
            }
            "lane.credit" => {
                let Some(add_bytes) = parse_lane_window(obj.get("addBytes")) else {
                    return false;
                };
                let stream = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.closed {
                        return false;
                    }
                    state.streams.get(&stream_id).cloned()
                };
                if let Some(s) = stream {
                    s.apply_remote_credit(add_bytes);
                }
                true
            }
            "stream.end" => {
                let stream = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.closed {
                        return false;
                    }
                    state.streams.get(&stream_id).cloned()
                };
                if let Some(s) = stream {
                    s.deliver_remote_end();
                }
                true
            }
            "stream.cancel" => {
                let err = match obj.get("error") {
                    None => None,
                    Some(raw_err) => match parse_lane_error(raw_err) {
                        Some(parsed) => Some(parsed),
                        None => return false,
                    },
                };
                self.handle_stream_cancel(stream_id, err);
                true
            }
            _ => false,
        }
    }

    fn handle_bytes(&self, stream_id: u32, data: &[u8]) -> bool {
        let stream = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return false;
            }
            state.streams.get(&stream_id).cloned()
        };
        if let Some(s) = stream {
            s.deliver_bytes(data);
        }
        true
    }

    fn handle_lane_ack(self: &Arc<Self>, stream_id: u32, ack: Result<usize, PortError>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        let Some(pending) = state.pending_opens.get_mut(&stream_id) else {
            return;
        };
        match ack {
            Ok(peer_window) => {
                let weak_mux = Arc::downgrade(self);
                let on_closed: Arc<dyn Fn(u32) + Send + Sync> = Arc::new(move |id| {
                    if let Some(mux) = weak_mux.upgrade() {
                        let mut guard = mux.state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.streams.remove(&id);
                    }
                });
                let stream = Arc::new(MuxStreamHandle::new(
                    stream_id,
                    self.host_id.clone(),
                    self.generation,
                    peer_window,
                    pending.local_window,
                    self.max_frame_bytes,
                    Arc::clone(&self.transport),
                    on_closed,
                ));
                pending.result = Some(Ok(Arc::clone(&stream)));
                state.streams.insert(stream_id, stream);
            }
            Err(err) => {
                pending.result = Some(Err(err));
            }
        }
        self.ack_cv.notify_all();
    }

    fn handle_stream_cancel(&self, stream_id: u32, error: Option<PortError>) {
        let active_stream = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            if let Some(stream) = state.streams.get(&stream_id).cloned() {
                Some(stream)
            } else {
                if let Some(pending) = state.pending_opens.get_mut(&stream_id) {
                    pending.result = Some(Err(error.clone().unwrap_or_else(|| {
                        PortError::new("unavailable", format!("Stream {stream_id} cancelled"))
                    })));
                    self.ack_cv.notify_all();
                }
                None
            }
        };
        if let Some(stream) = active_stream {
            stream.deliver_cancel(error);
        }
    }

    fn close(&self, error: Option<PortError>) {
        let close_err = error.unwrap_or_else(|| PortError::new("unavailable", "Data lane closed"));
        let active_streams: Vec<Arc<MuxStreamHandle>> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            state.closed = true;
            state.close_error = Some(close_err.clone());
            for pending in state.pending_opens.values_mut() {
                pending.result = Some(Err(close_err.clone()));
            }
            self.ack_cv.notify_all();
            state.streams.drain().map(|(_, s)| s).collect()
        };
        for stream in active_streams {
            stream.deliver_cancel(Some(close_err.clone()));
        }
    }
}

/// Generation-scoped Data Lane frame router keyed by `(host_id, generation)`.
///
/// The desktop broker feeds incoming Data Lane frames into [`Self::route_json`] and
/// [`Self::route_bytes`] and notifies disconnects/resyncs via [`Self::close_host`] or
/// [`Self::close_host_generation`].
pub struct GenerationMuxRouter {
    transport: Arc<dyn FrameTransport>,
    default_window_bytes: usize,
    max_streams: usize,
    max_frame_bytes: usize,
    muxes: Mutex<HashMap<HostGeneration, Arc<MuxInstance>>>,
}

impl GenerationMuxRouter {
    pub fn new(transport: Arc<dyn FrameTransport>) -> Self {
        Self::with_limits(
            transport,
            DEFAULT_STREAM_WINDOW_BYTES,
            MAX_LANE_STREAMS,
            BYTES_PER_FRAME,
        )
    }

    pub fn with_limits(
        transport: Arc<dyn FrameTransport>,
        default_window_bytes: usize,
        max_streams: usize,
        max_frame_bytes: usize,
    ) -> Self {
        Self {
            transport,
            default_window_bytes: default_window_bytes.clamp(1, MAX_STREAM_WINDOW_BYTES),
            max_streams: max_streams.max(1),
            max_frame_bytes: max_frame_bytes.clamp(1, BYTES_PER_FRAME),
            muxes: Mutex::new(HashMap::new()),
        }
    }

    /// Opens a Data Lane stream scoped strictly to `(host_id, generation)`.
    pub fn open_stream(
        &self,
        host_id: &str,
        generation: u64,
        target: LaneTarget,
        meta: Option<Map<String, Value>>,
        options: OpenStreamOptions,
    ) -> Result<Arc<MuxStreamHandle>, PortError> {
        let key = HostGeneration::new(host_id, generation);
        let (mux, stale) = {
            let mut map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            let mut stale = Vec::new();
            let stale_keys: Vec<HostGeneration> = map
                .keys()
                .filter(|existing| existing.host_id == host_id && existing.generation != generation)
                .cloned()
                .collect();
            for stale_key in stale_keys {
                if let Some(old) = map.remove(&stale_key) {
                    stale.push(old);
                }
            }
            let mux = map
                .entry(key)
                .or_insert_with(|| {
                    Arc::new(MuxInstance::new(
                        host_id.to_string(),
                        generation,
                        Arc::clone(&self.transport),
                        self.default_window_bytes,
                        self.max_streams,
                        self.max_frame_bytes,
                    ))
                })
                .clone();
            (mux, stale)
        };
        for old in stale {
            old.close(Some(PortError::new(
                "unavailable",
                "Remote host generation superseded",
            )));
        }
        mux.open_stream(target, meta, options)
    }

    /// Routes an incoming JSON Data Lane control frame for `(host_id, generation)`.
    /// Returns `false` if the generation is unknown/stale or the frame is malformed.
    pub fn route_json(&self, host_id: &str, generation: u64, value: &Value) -> bool {
        let mux = {
            let map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&HostGeneration::new(host_id, generation)).cloned()
        };
        mux.is_some_and(|m| m.handle_json(value))
    }

    /// Routes an incoming binary Data Lane frame for `(host_id, generation)`.
    /// Returns `false` if the generation is unknown or stale.
    pub fn route_bytes(&self, host_id: &str, generation: u64, stream_id: u32, data: &[u8]) -> bool {
        let mux = {
            let map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&HostGeneration::new(host_id, generation)).cloned()
        };
        mux.is_some_and(|m| m.handle_bytes(stream_id, data))
    }

    /// Closes all Data Lane streams for every generation of `host_id` (e.g. on disconnect/resync).
    pub fn close_host(&self, host_id: &str, reason: &str) {
        let removed: Vec<Arc<MuxInstance>> = {
            let mut map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<HostGeneration> = map
                .keys()
                .filter(|k| k.host_id == host_id)
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for mux in removed {
            mux.close(Some(PortError::new("unavailable", reason)));
        }
    }

    /// Closes Data Lane streams for one specific `(host_id, generation)`.
    pub fn close_host_generation(&self, host_id: &str, generation: u64, reason: &str) {
        let removed = {
            let mut map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&HostGeneration::new(host_id, generation))
        };
        if let Some(mux) = removed {
            mux.close(Some(PortError::new("unavailable", reason)));
        }
    }

    /// Closes all tracked Data Lane sessions across all hosts.
    pub fn close_all(&self, reason: &str) {
        let removed: Vec<Arc<MuxInstance>> = {
            let mut map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, m)| m).collect()
        };
        for mux in removed {
            mux.close(Some(PortError::new("unavailable", reason)));
        }
    }

    pub fn active_stream_count(&self, host_id: &str, generation: u64) -> usize {
        let mux = {
            let map = self.muxes.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&HostGeneration::new(host_id, generation)).cloned()
        };
        mux.map_or(0, |m| m.active_count())
    }
}

fn parse_lane_stream_id(value: Option<&Value>) -> Option<u32> {
    let n = parse_json_u64(value)?;
    if n >= 1 && n <= u32::MAX as u64 {
        Some(n as u32)
    } else {
        None
    }
}

fn parse_lane_window(value: Option<&Value>) -> Option<usize> {
    let n = parse_json_u64(value)?;
    if n >= 1 && n <= MAX_STREAM_WINDOW_BYTES as u64 {
        usize::try_from(n).ok()
    } else {
        None
    }
}

fn parse_lane_error(value: &Value) -> Option<PortError> {
    let obj = value.as_object()?;
    let code = obj.get("code")?.as_str()?;
    if !is_known_port_error_code(code) {
        return None;
    }
    let message = obj.get("message")?.as_str()?;
    if message.len() > MAX_ERROR_MESSAGE_CHARS {
        return None;
    }
    let log = obj
        .get("log")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= MAX_ERROR_MESSAGE_CHARS)
        .map(str::to_string);
    let data = match obj.get("data") {
        None => None,
        Some(d) => {
            let serialized = serde_json::to_vec(d).ok()?;
            if serialized.len() <= MAX_LANE_META_BYTES {
                Some(d.clone())
            } else {
                None
            }
        }
    };
    Some(PortError {
        code: code.to_string(),
        message: message.to_string(),
        log,
        data,
    })
}

fn sanitize_lane_meta(
    meta: Option<Map<String, Value>>,
) -> Result<Option<Map<String, Value>>, PortError> {
    let Some(raw) = meta else {
        return Ok(None);
    };
    let mut cleaned = Map::new();
    for (k, v) in raw {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        cleaned.insert(k, v);
    }
    let serialized = serde_json::to_vec(&cleaned).map_err(|_| {
        PortError::new("invalid_params", "Invalid lane.open metadata or parameters")
    })?;
    if serialized.len() > MAX_LANE_META_BYTES {
        return Err(PortError::new(
            "invalid_params",
            "Invalid lane.open metadata or parameters",
        ));
    }
    Ok(Some(cleaned))
}
