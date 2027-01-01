//! Lifecycle-bound native PluginStreamBus v1 session and viewer stream handles
//! for the verified `sh.kettu.remote-desktop` helper binary.
//!
//! Enforces one-time 32-byte constant-time token authentication, strict binary
//! framing and window bounds, bounded inbound/outbound queues, nonblocking poll,
//! and automatic input release + stream teardown on `Drop`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::protocol::{
    AckPayload, BusFrame, BusFrameDecoder, CONTROL_INIT_WINDOW, FrameType,
    MAX_BUS_FRAME_PAYLOAD_BYTES, MAX_LANE_STREAMS, PLUGIN_STREAM_TOKEN_BYTES,
    REMOTE_DESKTOP_CONTROL_CHANNEL, REMOTE_DESKTOP_VIDEO_CHANNEL, RdControlDecoder,
    VIDEO_INIT_WINDOW, constant_time_eq, decode_ack_payload, decode_credit_payload,
    encode_ack_error_payload, encode_bus_frame, encode_credit_payload, encode_error_payload,
    encode_open_payload, encode_rd_control_message, generate_session_token, is_initiator_stream_id,
    validate_host_to_plugin_control, validate_open_identity, validate_plugin_to_host_control,
    zero_bytes,
};
use super::transport::{LocalBusListener, LocalReader, LocalWriter, ReadStatus, StopSignal};

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const SOCKET_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
const SEND_CREDIT_TIMEOUT: Duration = Duration::from_secs(5);
const INPUT_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_AUTH_FAILURES: usize = 5;

const READ_CHUNK_BYTES: usize = 64 * 1024;
const MAX_WRITE_QUEUE_BYTES: usize = 4 * 1024 * 1024;
const MAX_WRITE_QUEUE_FRAMES: usize = 1024;
const MAX_VIEWER_QUEUE_EVENTS: usize = 512;
const MAX_VIEWER_QUEUE_BYTES: usize = (CONTROL_INIT_WINDOW + VIDEO_INIT_WINDOW) as usize;
const CONTROL_CREDIT_THRESHOLD: u32 = CONTROL_INIT_WINDOW / 4;
const VIDEO_CREDIT_THRESHOLD: u32 = VIDEO_INIT_WINDOW / 4;

/// Decoded plugin->host events returned by [`ViewerStreams::poll`].
#[derive(Clone, Debug, PartialEq)]
pub enum ViewerEvent {
    Control(Value),
    Video(Vec<u8>),
}

/// Shareable handle to the active helper's local PluginStreamBus.
#[derive(Clone)]
pub struct ViewerBus {
    inner: Arc<BusInner>,
}

/// Owns the helper bus listener and background I/O threads for the helper's lifetime.
pub(super) struct BusOwner {
    inner: Arc<BusInner>,
    io_thread: Option<JoinHandle<()>>,
}

/// Active viewer `rd/control` + `rd/video` streams opened into the local helper.
pub struct ViewerStreams {
    inner: Arc<BusInner>,
    control_id: u32,
    video_id: u32,
    viewer: Arc<ViewerChannel>,
    held_inputs: Vec<(String, Value)>,
    sent_input: bool,
    closed: bool,
}

enum StreamKind {
    Control {
        decoder: RdControlDecoder,
        buffered_wire_bytes: u32,
    },
    Video,
}

struct ActiveStream {
    kind: StreamKind,
    sibling_id: u32,
    send_credit: u32,
    recv_remaining: u32,
    local_ended: bool,
    remote_ended: bool,
    viewer: Arc<ViewerChannel>,
}

enum PendingOpenState {
    Waiting,
    Resolved(Result<u32, &'static str>),
}

struct BusState {
    connected: bool,
    closed: bool,
    next_stream_id: u32,
    displays: Vec<Value>,
    pending_opens: HashMap<u32, PendingOpenState>,
    streams: HashMap<u32, ActiveStream>,
}

struct WriteQueue {
    frames: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    closed: bool,
}

struct BusInner {
    state: Mutex<BusState>,
    state_cv: Condvar,
    writer: Mutex<WriteQueue>,
    writer_cv: Condvar,
    stop_signal: StopSignal,
}

struct QueuedViewerEvent {
    event: ViewerEvent,
    wire_bytes: u32,
}

struct ViewerQueue {
    events: VecDeque<QueuedViewerEvent>,
    queued_bytes: usize,
    consumed_control: u32,
    consumed_video: u32,
    video_remote_ended: bool,
    closed: bool,
    close_error: Option<&'static str>,
}

struct ViewerChannel {
    queue: Mutex<ViewerQueue>,
    drain_cv: Condvar,
}

impl ViewerChannel {
    fn new() -> Self {
        Self {
            queue: Mutex::new(ViewerQueue {
                events: VecDeque::new(),
                queued_bytes: 0,
                consumed_control: 0,
                consumed_video: 0,
                video_remote_ended: false,
                closed: false,
                close_error: None,
            }),
            drain_cv: Condvar::new(),
        }
    }

    fn is_closed(&self) -> bool {
        self.queue.lock().map(|q| q.closed).unwrap_or(true)
    }

    fn push_event(&self, event: ViewerEvent, wire_bytes: u32) -> Result<(), &'static str> {
        let mut q = self.queue.lock().map_err(|_| "stream_closed")?;
        if q.closed {
            return Err("stream_closed");
        }
        let next_bytes = q.queued_bytes.saturating_add(wire_bytes as usize);
        if q.events.len() >= MAX_VIEWER_QUEUE_EVENTS || next_bytes > MAX_VIEWER_QUEUE_BYTES {
            q.closed = true;
            q.close_error = Some("viewer_queue_full");
            self.drain_cv.notify_all();
            return Err("viewer_queue_full");
        }
        q.queued_bytes = next_bytes;
        q.events.push_back(QueuedViewerEvent { event, wire_bytes });
        Ok(())
    }

    fn mark_video_ended(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.video_remote_ended = true;
            self.drain_cv.notify_all();
        }
    }

    fn mark_closed(&self, error: Option<&'static str>) {
        if let Ok(mut q) = self.queue.lock()
            && !q.closed
        {
            q.closed = true;
            q.close_error = error;
            self.drain_cv.notify_all();
        }
    }

    fn wait_video_drain(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let Ok(mut q) = self.queue.lock() else {
            return;
        };
        while !q.video_remote_ended && !q.closed {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let Ok((next, _)) = self.drain_cv.wait_timeout(q, remaining) else {
                break;
            };
            q = next;
        }
    }
}

impl BusInner {
    fn new(stop_signal: StopSignal) -> Self {
        Self {
            state: Mutex::new(BusState {
                connected: false,
                closed: false,
                next_stream_id: 2,
                displays: Vec::new(),
                pending_opens: HashMap::new(),
                streams: HashMap::new(),
            }),
            state_cv: Condvar::new(),
            writer: Mutex::new(WriteQueue {
                frames: VecDeque::new(),
                queued_bytes: 0,
                closed: false,
            }),
            writer_cv: Condvar::new(),
            stop_signal,
        }
    }

    fn is_closed(&self) -> bool {
        self.state.lock().map(|s| s.closed).unwrap_or(true)
    }

    fn set_displays(&self, displays: Vec<Value>) {
        if let Ok(mut s) = self.state.lock()
            && !s.closed
        {
            s.displays = displays;
        }
    }

    fn enqueue_encoded(&self, encoded: Vec<u8>) -> Result<(), &'static str> {
        let mut w = self.writer.lock().map_err(|_| "bus_closed")?;
        if w.closed {
            return Err("bus_closed");
        }
        let next_bytes = w.queued_bytes.saturating_add(encoded.len());
        if w.frames.len() >= MAX_WRITE_QUEUE_FRAMES || next_bytes > MAX_WRITE_QUEUE_BYTES {
            return Err("write_queue_full");
        }
        w.queued_bytes = next_bytes;
        w.frames.push_back(encoded);
        self.writer_cv.notify_one();
        Ok(())
    }

    fn send_frame(
        &self,
        frame_type: FrameType,
        stream_id: u32,
        payload: &[u8],
    ) -> Result<(), &'static str> {
        let encoded = encode_bus_frame(frame_type, stream_id, payload)?;
        self.enqueue_encoded(encoded)
    }

    fn wait_writer_idle(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let Ok(mut w) = self.writer.lock() else {
            return;
        };
        while !w.frames.is_empty() && !w.closed {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let Ok((next, _)) = self.writer_cv.wait_timeout(w, remaining) else {
                break;
            };
            w = next;
        }
    }

    fn close_all(&self, reason: &'static str) {
        let viewers: Vec<Arc<ViewerChannel>> = {
            let Ok(mut s) = self.state.lock() else {
                self.stop_signal.signal();
                return;
            };
            if s.closed {
                self.stop_signal.signal();
                return;
            }
            s.closed = true;
            s.connected = false;
            s.displays.clear();
            for entry in s.pending_opens.values_mut() {
                *entry = PendingOpenState::Resolved(Err(reason));
            }
            let drained: Vec<Arc<ViewerChannel>> =
                s.streams.drain().map(|(_, st)| st.viewer).collect();
            self.state_cv.notify_all();
            drained
        };

        for viewer in viewers {
            viewer.mark_closed(Some(reason));
        }

        if let Ok(mut w) = self.writer.lock() {
            w.closed = true;
            w.frames.clear();
            w.queued_bytes = 0;
            self.writer_cv.notify_all();
        }
        self.stop_signal.signal();
    }

    fn wait_connected(&self, timeout: Duration) -> Result<(), &'static str> {
        let deadline = Instant::now() + timeout;
        let mut s = self.state.lock().map_err(|_| "helper_unavailable")?;
        while !s.connected {
            if s.closed {
                return Err("helper_unavailable");
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("helper_timeout");
            }
            let remaining = deadline.saturating_duration_since(now);
            let (next, _) = self
                .state_cv
                .wait_timeout(s, remaining)
                .map_err(|_| "helper_unavailable")?;
            s = next;
        }
        Ok(())
    }

    fn allocate_stream_pair(&self) -> Result<(u32, u32), &'static str> {
        let mut s = self.state.lock().map_err(|_| "helper_unavailable")?;
        if s.closed || !s.connected {
            return Err("helper_unavailable");
        }
        let active = s.streams.len().saturating_add(s.pending_opens.len());
        if active.saturating_add(2) > MAX_LANE_STREAMS {
            return Err("too_many_streams");
        }
        let first = s.next_stream_id;
        let second = first.checked_add(2).ok_or("stream_ids_exhausted")?;
        let after = second.checked_add(2).unwrap_or(0);
        if first == 0 || (first & 1) != 0 || (second & 1) != 0 {
            return Err("stream_ids_exhausted");
        }
        s.next_stream_id = after;
        Ok((first, second))
    }

    fn open_single_stream(
        &self,
        stream_id: u32,
        sibling_id: u32,
        channel: &str,
        init_window: u32,
        meta: &Value,
        device_id: &str,
        device_name: &str,
        kind: StreamKind,
        viewer: Arc<ViewerChannel>,
    ) -> Result<(), &'static str> {
        let open_payload =
            encode_open_payload(channel, init_window, meta, device_id, device_name, "direct")?;
        let open_frame = encode_bus_frame(FrameType::Open, stream_id, &open_payload)?;

        {
            let mut s = self.state.lock().map_err(|_| "helper_unavailable")?;
            if s.closed || !s.connected {
                return Err("helper_unavailable");
            }
            s.pending_opens.insert(stream_id, PendingOpenState::Waiting);
        }

        if let Err(err) = self.enqueue_encoded(open_frame) {
            if let Ok(mut s) = self.state.lock() {
                s.pending_opens.remove(&stream_id);
            }
            return Err(err);
        }

        let deadline = Instant::now() + OPEN_TIMEOUT;
        let mut s = self.state.lock().map_err(|_| "helper_unavailable")?;
        loop {
            match s.pending_opens.get(&stream_id) {
                Some(PendingOpenState::Resolved(result)) => {
                    let result = *result;
                    s.pending_opens.remove(&stream_id);
                    let send_credit = result?;
                    if s.closed {
                        return Err("helper_unavailable");
                    }
                    s.streams.insert(
                        stream_id,
                        ActiveStream {
                            kind,
                            sibling_id,
                            send_credit,
                            recv_remaining: init_window,
                            local_ended: false,
                            remote_ended: false,
                            viewer,
                        },
                    );
                    return Ok(());
                }
                Some(PendingOpenState::Waiting) => {
                    if s.closed {
                        s.pending_opens.remove(&stream_id);
                        return Err("helper_unavailable");
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        s.pending_opens.remove(&stream_id);
                        drop(s);
                        let _ = self.send_frame(
                            FrameType::Cancel,
                            stream_id,
                            &encode_error_payload("timeout", "Timed out waiting for ACK"),
                        );
                        return Err("open_timeout");
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    let (next, _) = self
                        .state_cv
                        .wait_timeout(s, remaining)
                        .map_err(|_| "helper_unavailable")?;
                    s = next;
                }
                None => return Err("helper_unavailable"),
            }
        }
    }

    fn send_stream_data(&self, stream_id: u32, mut data: &[u8]) -> Result<(), &'static str> {
        while !data.is_empty() {
            let chunk_len = data.len().min(MAX_BUS_FRAME_PAYLOAD_BYTES);
            let chunk = &data[..chunk_len];
            let need = chunk_len as u32;

            let deadline = Instant::now() + SEND_CREDIT_TIMEOUT;
            {
                let mut s = self.state.lock().map_err(|_| "stream_closed")?;
                loop {
                    if s.closed {
                        return Err("stream_closed");
                    }
                    let Some(stream) = s.streams.get_mut(&stream_id) else {
                        return Err("stream_closed");
                    };
                    if stream.local_ended {
                        return Err("stream_closed");
                    }
                    if stream.send_credit >= need {
                        stream.send_credit -= need;
                        break;
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        return Err("control_backpressure_timeout");
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    let (next, _) = self
                        .state_cv
                        .wait_timeout(s, remaining)
                        .map_err(|_| "stream_closed")?;
                    s = next;
                }
            }

            self.send_frame(FrameType::Data, stream_id, chunk)?;
            data = &data[chunk_len..];
        }
        Ok(())
    }

    fn send_stream_end(&self, stream_id: u32) -> Result<(), &'static str> {
        let should_send = {
            let mut s = self.state.lock().map_err(|_| "stream_closed")?;
            if s.closed {
                return Err("stream_closed");
            }
            let Some(stream) = s.streams.get_mut(&stream_id) else {
                return Err("stream_closed");
            };
            if stream.local_ended {
                false
            } else {
                stream.local_ended = true;
                true
            }
        };
        if should_send {
            self.send_frame(FrameType::End, stream_id, &[])?;
        }
        Ok(())
    }

    fn grant_recv_credit(&self, stream_id: u32, add_bytes: u32) {
        if add_bytes == 0 {
            return;
        }
        let granted = {
            let Ok(mut s) = self.state.lock() else {
                return;
            };
            if s.closed {
                return;
            }
            let Some(stream) = s.streams.get_mut(&stream_id) else {
                return;
            };
            if stream.remote_ended {
                return;
            }
            let max_window = match stream.kind {
                StreamKind::Control { .. } => CONTROL_INIT_WINDOW,
                StreamKind::Video => VIDEO_INIT_WINDOW,
            };
            let headroom = max_window.saturating_sub(stream.recv_remaining);
            let grant = add_bytes.min(headroom);
            if grant == 0 {
                return;
            }
            stream.recv_remaining += grant;
            grant
        };
        if let Ok(payload) = encode_credit_payload(granted) {
            let _ = self.send_frame(FrameType::Credit, stream_id, &payload);
        }
    }

    fn close_viewer_streams(&self, control_id: u32, video_id: u32) {
        let mut to_cancel = Vec::with_capacity(2);
        let mut viewer_ref = None;
        if let Ok(mut s) = self.state.lock() {
            for id in [control_id, video_id] {
                if let Some(st) = s.streams.remove(&id) {
                    if viewer_ref.is_none() {
                        viewer_ref = Some(st.viewer);
                    }
                    let clean = st.local_ended && st.remote_ended;
                    if !clean && !s.closed {
                        to_cancel.push(id);
                    }
                }
            }
            self.state_cv.notify_all();
        }
        if let Some(viewer) = viewer_ref {
            viewer.mark_closed(None);
        }
        for id in to_cancel {
            let _ = self.send_frame(FrameType::Cancel, id, &[]);
        }
    }

    fn handle_incoming_frame(&self, frame: BusFrame) -> bool {
        match frame.frame_type {
            FrameType::Open => {
                let code = if is_initiator_stream_id(frame.stream_id) {
                    "unsupported"
                } else {
                    "invalid_params"
                };
                let msg = if code == "unsupported" {
                    "Outbound data streams are not supported"
                } else {
                    "Invalid stream id"
                };
                let _ = self.send_frame(
                    FrameType::Ack,
                    frame.stream_id,
                    &encode_ack_error_payload(code, msg),
                );
                true
            }
            FrameType::Ack => {
                let parsed = decode_ack_payload(&frame.payload);
                if let Ok(mut s) = self.state.lock()
                    && let Some(slot) = s.pending_opens.get_mut(&frame.stream_id)
                {
                    *slot = match parsed {
                        Some(AckPayload::Ok { init_window }) => {
                            PendingOpenState::Resolved(Ok(init_window))
                        }
                        Some(AckPayload::Err) => PendingOpenState::Resolved(Err("stream_rejected")),
                        None => PendingOpenState::Resolved(Err("invalid_ack")),
                    };
                    self.state_cv.notify_all();
                }
                true
            }
            FrameType::Data => {
                self.handle_incoming_data(frame.stream_id, frame.payload);
                true
            }
            FrameType::Credit => {
                self.handle_incoming_credit(frame.stream_id, &frame.payload);
                true
            }
            FrameType::End => {
                self.handle_incoming_end(frame.stream_id);
                true
            }
            FrameType::Cancel => {
                self.handle_incoming_cancel(frame.stream_id, "stream_cancelled");
                true
            }
            FrameType::Error => {
                if frame.stream_id == 0 {
                    self.close_all("plugin_protocol_error");
                    return false;
                }
                self.handle_incoming_cancel(frame.stream_id, "plugin_stream_error");
                true
            }
        }
    }

    fn handle_incoming_data(&self, stream_id: u32, payload: Vec<u8>) {
        if payload.is_empty() {
            return;
        }
        let len_u32 = match u32::try_from(payload.len()) {
            Ok(n) => n,
            Err(_) => {
                self.cancel_stream_pair(stream_id, "frame_too_large");
                return;
            }
        };

        enum Delivery {
            None,
            Video {
                viewer: Arc<ViewerChannel>,
                chunk: Vec<u8>,
                wire_bytes: u32,
            },
            Control {
                viewer: Arc<ViewerChannel>,
                messages: Vec<Value>,
                wire_bytes: u32,
            },
            ProtocolError(&'static str),
        }

        let delivery = {
            let Ok(mut s) = self.state.lock() else {
                return;
            };
            let Some(stream) = s.streams.get_mut(&stream_id) else {
                return;
            };
            if stream.remote_ended {
                Delivery::ProtocolError("data_after_end")
            } else if len_u32 > stream.recv_remaining {
                Delivery::ProtocolError("recv_window_exceeded")
            } else {
                stream.recv_remaining -= len_u32;
                let viewer = Arc::clone(&stream.viewer);
                match &mut stream.kind {
                    StreamKind::Video => Delivery::Video {
                        viewer,
                        chunk: payload,
                        wire_bytes: len_u32,
                    },
                    StreamKind::Control {
                        decoder,
                        buffered_wire_bytes,
                    } => {
                        *buffered_wire_bytes = buffered_wire_bytes.saturating_add(len_u32);
                        match decoder.push(&payload) {
                            Ok(messages) => {
                                if messages.is_empty() {
                                    Delivery::None
                                } else {
                                    let wire_bytes = *buffered_wire_bytes;
                                    *buffered_wire_bytes = 0;
                                    Delivery::Control {
                                        viewer,
                                        messages,
                                        wire_bytes,
                                    }
                                }
                            }
                            Err(err) => Delivery::ProtocolError(err),
                        }
                    }
                }
            }
        };

        match delivery {
            Delivery::None => {}
            Delivery::ProtocolError(err) => {
                self.cancel_stream_pair(stream_id, err);
            }
            Delivery::Video {
                viewer,
                chunk,
                wire_bytes,
            } => {
                if let Err(err) = viewer.push_event(ViewerEvent::Video(chunk), wire_bytes) {
                    self.cancel_stream_pair(stream_id, err);
                }
            }
            Delivery::Control {
                viewer,
                messages,
                wire_bytes,
            } => {
                let mut valid = Vec::with_capacity(messages.len());
                for msg in messages {
                    if validate_plugin_to_host_control(&msg) {
                        valid.push(msg);
                    }
                }
                if valid.is_empty() {
                    // All decoded messages were ignored; return their receive window immediately.
                    self.grant_recv_credit(stream_id, wire_bytes);
                    return;
                }
                let count = valid.len();
                for (idx, msg) in valid.into_iter().enumerate() {
                    let accounted = if idx + 1 == count { wire_bytes } else { 0 };
                    if let Err(err) = viewer.push_event(ViewerEvent::Control(msg), accounted) {
                        self.cancel_stream_pair(stream_id, err);
                        return;
                    }
                }
            }
        }
    }

    fn handle_incoming_credit(&self, stream_id: u32, payload: &[u8]) {
        let Some(add_bytes) = decode_credit_payload(payload) else {
            self.cancel_stream_pair(stream_id, "invalid_credit");
            return;
        };
        if let Ok(mut s) = self.state.lock()
            && let Some(stream) = s.streams.get_mut(&stream_id)
        {
            stream.send_credit = stream
                .send_credit
                .saturating_add(add_bytes)
                .min(super::protocol::MAX_STREAM_WINDOW_BYTES);
            self.state_cv.notify_all();
        }
    }

    fn handle_incoming_end(&self, stream_id: u32) {
        let mut is_video = false;
        let mut viewer_opt = None;
        let mut close_sibling = None;

        if let Ok(mut s) = self.state.lock()
            && let Some(stream) = s.streams.get_mut(&stream_id)
        {
            stream.remote_ended = true;
            viewer_opt = Some(Arc::clone(&stream.viewer));
            is_video = matches!(stream.kind, StreamKind::Video);
            let local_ended = stream.local_ended;
            let sibling_id = stream.sibling_id;
            if local_ended {
                s.streams.remove(&stream_id);
            } else if !is_video {
                // Unexpected remote END on control closes the viewer after queued events drain.
                close_sibling = Some(sibling_id);
            }
        }

        if let Some(viewer) = viewer_opt {
            if is_video {
                viewer.mark_video_ended();
            } else if close_sibling.is_some() {
                viewer.mark_closed(Some("stream_closed"));
            }
        }
        if let Some(sibling_id) = close_sibling {
            self.cancel_stream_pair(sibling_id, "stream_closed");
        }
    }

    fn handle_incoming_cancel(&self, stream_id: u32, err: &'static str) {
        let mut sibling_to_cancel = None;
        let mut viewer_opt = None;

        if let Ok(mut s) = self.state.lock() {
            if let Some(slot) = s.pending_opens.get_mut(&stream_id) {
                *slot = PendingOpenState::Resolved(Err(err));
                self.state_cv.notify_all();
                return;
            }
            if let Some(st) = s.streams.remove(&stream_id) {
                viewer_opt = Some(st.viewer);
                if s.streams.remove(&st.sibling_id).is_some() && !s.closed {
                    sibling_to_cancel = Some(st.sibling_id);
                }
                self.state_cv.notify_all();
            }
        }

        if let Some(viewer) = viewer_opt {
            viewer.mark_closed(Some(err));
        }
        if let Some(sibling_id) = sibling_to_cancel {
            let _ = self.send_frame(FrameType::Cancel, sibling_id, &[]);
        }
    }

    fn cancel_stream_pair(&self, stream_id: u32, err: &'static str) {
        let mut to_cancel = Vec::with_capacity(2);
        let mut viewer_opt = None;

        if let Ok(mut s) = self.state.lock()
            && let Some(st) = s.streams.remove(&stream_id)
        {
            viewer_opt = Some(st.viewer);
            if !s.closed {
                to_cancel.push(stream_id);
            }
            if s.streams.remove(&st.sibling_id).is_some() && !s.closed {
                to_cancel.push(st.sibling_id);
            }
            self.state_cv.notify_all();
        }

        if let Some(viewer) = viewer_opt {
            viewer.mark_closed(Some(err));
        }
        let payload = encode_error_payload("invalid_params", err);
        for id in to_cancel {
            let _ = self.send_frame(FrameType::Cancel, id, &payload);
        }
    }
}

impl BusOwner {
    /// Binds a private local listener, generates a 32-byte one-time token, and spawns
    /// the background accept/auth/reader thread.
    pub(super) fn start() -> Result<(Self, String, [u8; PLUGIN_STREAM_TOKEN_BYTES]), &'static str> {
        let token = generate_session_token()?;
        let listener = LocalBusListener::bind_random()?;
        let socket_path = listener.socket_path().to_owned();
        let stop_signal = listener.stop_signal();
        let inner = Arc::new(BusInner::new(stop_signal));

        let thread_inner = Arc::clone(&inner);
        let thread_token = token;
        let io_thread = thread::Builder::new()
            .name("rd-bus-io".into())
            .spawn(move || {
                run_io_loop(listener, thread_token, thread_inner);
            })
            .map_err(|_| {
                inner.close_all("bus_thread_failed");
                "bus_thread_failed"
            })?;

        Ok((
            Self {
                inner,
                io_thread: Some(io_thread),
            },
            socket_path,
            token,
        ))
    }

    pub(super) fn viewer_bus(&self) -> ViewerBus {
        ViewerBus {
            inner: Arc::clone(&self.inner),
        }
    }

    pub(super) fn authenticated(&self, wait: Duration) -> bool {
        self.inner.wait_connected(wait).is_ok()
    }

    pub(super) fn set_displays(&self, displays: Vec<Value>) {
        self.inner.set_displays(displays);
    }

    pub(super) fn shutdown(&mut self) {
        self.inner.close_all("helper_stopped");
        if let Some(handle) = self.io_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BusOwner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ViewerBus {
    /// Returns the latest validated display list reported by the helper.
    pub fn displays(&self) -> Vec<Value> {
        match self.inner.state.lock() {
            Ok(s) if !s.closed => s.displays.clone(),
            _ => Vec::new(),
        }
    }

    /// Opens paired `rd/control` and `rd/video` streams for a viewer session.
    pub fn open(
        &self,
        viewer: &str,
        device_id: &str,
        device_name: &str,
    ) -> Result<ViewerStreams, &'static str> {
        validate_open_identity(viewer, device_id, device_name)?;
        self.inner.wait_connected(SOCKET_CONNECT_TIMEOUT)?;

        let (control_id, video_id) = self.inner.allocate_stream_pair()?;
        let viewer_ch = Arc::new(ViewerChannel::new());

        let control_meta = json!({
            "viewerId": viewer,
            "peerDeviceId": device_id,
            "peerDeviceName": device_name,
            "via": "direct",
        });
        self.inner.open_single_stream(
            control_id,
            video_id,
            REMOTE_DESKTOP_CONTROL_CHANNEL,
            CONTROL_INIT_WINDOW,
            &control_meta,
            device_id,
            device_name,
            StreamKind::Control {
                decoder: RdControlDecoder::new(),
                buffered_wire_bytes: 0,
            },
            Arc::clone(&viewer_ch),
        )?;

        let video_meta = json!({ "viewerId": viewer });
        if let Err(err) = self.inner.open_single_stream(
            video_id,
            control_id,
            REMOTE_DESKTOP_VIDEO_CHANNEL,
            VIDEO_INIT_WINDOW,
            &video_meta,
            device_id,
            device_name,
            StreamKind::Video,
            Arc::clone(&viewer_ch),
        ) {
            self.inner.close_viewer_streams(control_id, video_id);
            return Err(err);
        }

        Ok(ViewerStreams {
            inner: Arc::clone(&self.inner),
            control_id,
            video_id,
            viewer: viewer_ch,
            held_inputs: Vec::new(),
            sent_input: false,
            closed: false,
        })
    }
}

impl ViewerStreams {
    /// Validates and sends one host->plugin `rd/control` message with 4-byte BE length framing.
    pub fn control(&mut self, msg: &Value) -> Result<(), &'static str> {
        if self.closed || self.viewer.is_closed() || self.inner.is_closed() {
            self.closed = true;
            return Err("stream_closed");
        }
        let validated = validate_host_to_plugin_control(msg)?;

        match validated.get("type").and_then(Value::as_str) {
            Some("input") => {
                if let Some(event) = validated.get("event") {
                    self.track_input_event(event);
                }
            }
            Some("input.releaseAll") => {
                self.held_inputs.clear();
            }
            Some("session.setMode") => {
                if validated.get("mode").and_then(Value::as_str) != Some("control") {
                    self.release_held_inputs()?;
                }
            }
            Some("video.pause") => {
                if validated.get("paused").and_then(Value::as_bool) == Some(true) {
                    self.release_held_inputs()?;
                }
            }
            _ => {}
        }

        self.write_control_value(&validated)
    }

    /// Nonblocking poll returning the next decoded `rd/control` message or raw `rd/video` chunk.
    pub fn poll(&mut self) -> Result<Option<ViewerEvent>, &'static str> {
        let mut control_credit = 0u32;
        let mut video_credit = 0u32;
        let outcome = {
            let mut q = self.viewer.queue.lock().map_err(|_| "stream_closed")?;
            if let Some(item) = q.events.pop_front() {
                q.queued_bytes = q.queued_bytes.saturating_sub(item.wire_bytes as usize);
                match &item.event {
                    ViewerEvent::Control(_) => {
                        q.consumed_control = q.consumed_control.saturating_add(item.wire_bytes);
                        if q.consumed_control >= CONTROL_CREDIT_THRESHOLD {
                            control_credit = q.consumed_control;
                            q.consumed_control = 0;
                        }
                    }
                    ViewerEvent::Video(_) => {
                        q.consumed_video = q.consumed_video.saturating_add(item.wire_bytes);
                        if q.consumed_video >= VIDEO_CREDIT_THRESHOLD {
                            video_credit = q.consumed_video;
                            q.consumed_video = 0;
                        }
                    }
                }
                Ok(Some(item.event))
            } else if q.closed {
                self.closed = true;
                Err(q.close_error.unwrap_or("stream_closed"))
            } else if self.closed || self.inner.is_closed() {
                self.closed = true;
                Err("stream_closed")
            } else {
                Ok(None)
            }
        };

        if control_credit > 0 {
            self.inner
                .grant_recv_credit(self.control_id, control_credit);
        }
        if video_credit > 0 {
            self.inner.grant_recv_credit(self.video_id, video_credit);
        }
        outcome
    }

    fn track_input_event(&mut self, event: &Value) {
        let Some(kind) = event.get("kind").and_then(Value::as_str) else {
            return;
        };
        let Some(action) = event.get("action").and_then(Value::as_str) else {
            return;
        };
        match kind {
            "key" => {
                let Some(code) = event.get("code").and_then(Value::as_str) else {
                    return;
                };
                self.sent_input = true;
                let id = format!("key:{code}");
                if action == "down" {
                    let release = json!({
                        "type": "input",
                        "event": {
                            "kind": "key",
                            "code": code,
                            "action": "up",
                            "modifiers": [],
                        }
                    });
                    if let Some(existing) = self.held_inputs.iter_mut().find(|(k, _)| k == &id) {
                        existing.1 = release;
                    } else {
                        self.held_inputs.push((id, release));
                    }
                } else if action == "up" {
                    self.held_inputs.retain(|(k, _)| k != &id);
                }
            }
            "mouseButton" => {
                let Some(button) = event.get("button").and_then(Value::as_str) else {
                    return;
                };
                self.sent_input = true;
                let id = format!("button:{button}");
                if action == "down" {
                    let release = json!({
                        "type": "input",
                        "event": {
                            "kind": "mouseButton",
                            "button": button,
                            "action": "up",
                            "modifiers": [],
                        }
                    });
                    if let Some(existing) = self.held_inputs.iter_mut().find(|(k, _)| k == &id) {
                        existing.1 = release;
                    } else {
                        self.held_inputs.push((id, release));
                    }
                } else if action == "up" {
                    self.held_inputs.retain(|(k, _)| k != &id);
                }
            }
            _ => {}
        }
    }

    fn release_held_inputs(&mut self) -> Result<(), &'static str> {
        if self.held_inputs.is_empty() {
            return Ok(());
        }
        let held: Vec<Value> = self
            .held_inputs
            .drain(..)
            .rev()
            .map(|(_, msg)| msg)
            .collect();
        for msg in held {
            self.write_control_value(&msg)?;
        }
        Ok(())
    }

    fn write_control_value(&mut self, value: &Value) -> Result<(), &'static str> {
        let framed = encode_rd_control_message(value)?;
        self.inner.send_stream_data(self.control_id, &framed)
    }

    fn close_internal(&mut self) {
        if self.closed {
            self.inner
                .close_viewer_streams(self.control_id, self.video_id);
            return;
        }
        self.closed = true;

        if self.sent_input && !self.viewer.is_closed() && !self.inner.is_closed() {
            let _ = self.release_held_inputs();
            if self.inner.send_stream_end(self.control_id).is_ok() {
                self.viewer.wait_video_drain(INPUT_DRAIN_TIMEOUT);
            }
        }
        self.inner
            .close_viewer_streams(self.control_id, self.video_id);
    }
}

impl Drop for ViewerStreams {
    fn drop(&mut self) {
        self.close_internal();
    }
}

enum AuthOutcome {
    Authenticated {
        reader: LocalReader,
        writer: LocalWriter,
        trailing: Vec<u8>,
    },
    Failed,
    Stopped,
}

fn authenticate_client(
    mut reader: LocalReader,
    writer: LocalWriter,
    expected_token: &[u8; PLUGIN_STREAM_TOKEN_BYTES],
) -> AuthOutcome {
    let deadline = Instant::now() + AUTH_TIMEOUT;
    let mut collected = Vec::with_capacity(PLUGIN_STREAM_TOKEN_BYTES);
    let mut tmp = [0u8; 4096];

    while collected.len() < PLUGIN_STREAM_TOKEN_BYTES {
        let now = Instant::now();
        if now >= deadline {
            zero_bytes(&mut collected);
            return AuthOutcome::Failed;
        }
        let remaining = deadline.saturating_duration_since(now);
        match reader.read_chunk(&mut tmp, Some(remaining)) {
            ReadStatus::Bytes(n) => {
                collected.extend_from_slice(&tmp[..n]);
                zero_bytes(&mut tmp[..n]);
            }
            ReadStatus::TimedOut => {
                zero_bytes(&mut collected);
                return AuthOutcome::Failed;
            }
            ReadStatus::Closed => {
                zero_bytes(&mut collected);
                return AuthOutcome::Stopped;
            }
        }
    }

    let valid = constant_time_eq(&collected[..PLUGIN_STREAM_TOKEN_BYTES], expected_token);
    if !valid {
        zero_bytes(&mut collected);
        return AuthOutcome::Failed;
    }

    let trailing = collected[PLUGIN_STREAM_TOKEN_BYTES..].to_vec();
    zero_bytes(&mut collected);
    AuthOutcome::Authenticated {
        reader,
        writer,
        trailing,
    }
}

fn run_writer_loop(mut writer: LocalWriter, inner: Arc<BusInner>) {
    loop {
        let next = {
            let Ok(mut w) = inner.writer.lock() else {
                break;
            };
            while w.frames.is_empty() && !w.closed {
                let Ok(guard) = inner.writer_cv.wait(w) else {
                    return;
                };
                w = guard;
            }
            if w.closed {
                break;
            }
            let frame = w.frames.pop_front();
            if let Some(ref bytes) = frame {
                w.queued_bytes = w.queued_bytes.saturating_sub(bytes.len());
            }
            let empty_after = w.frames.is_empty();
            drop(w);
            (frame, empty_after)
        };

        let (Some(bytes), empty_after) = next else {
            continue;
        };
        if writer.write_all(&bytes).is_err() {
            inner.close_all("bus_write_failed");
            break;
        }
        if empty_after {
            inner.writer_cv.notify_all();
        }
    }
}

fn run_io_loop(
    mut listener: LocalBusListener,
    mut expected_token: [u8; PLUGIN_STREAM_TOKEN_BYTES],
    inner: Arc<BusInner>,
) {
    let mut failed_attempts = 0usize;
    let authed = loop {
        if inner.is_closed() || failed_attempts >= MAX_AUTH_FAILURES {
            break None;
        }
        let (reader, writer) = match listener.accept() {
            Ok(Some(pair)) => pair,
            Ok(None) | Err(_) => break None,
        };
        if inner.is_closed() {
            listener.disconnect_current();
            break None;
        }
        match authenticate_client(reader, writer, &expected_token) {
            AuthOutcome::Authenticated {
                reader,
                writer,
                trailing,
            } => {
                // Consume and scrub one-time token immediately; never allow replay.
                zero_bytes(&mut expected_token);
                listener.close_listening();
                break Some((reader, writer, trailing));
            }
            AuthOutcome::Failed => {
                failed_attempts += 1;
                listener.disconnect_current();
            }
            AuthOutcome::Stopped => {
                if inner.is_closed() {
                    break None;
                }
                failed_attempts += 1;
                listener.disconnect_current();
            }
        }
    };

    zero_bytes(&mut expected_token);

    let Some((mut reader, writer, trailing)) = authed else {
        inner.close_all("helper_auth_failed");
        return;
    };

    let writer_inner = Arc::clone(&inner);
    let writer_thread = match thread::Builder::new()
        .name("rd-bus-writer".into())
        .spawn(move || run_writer_loop(writer, writer_inner))
    {
        Ok(handle) => handle,
        Err(_) => {
            inner.close_all("bus_writer_failed");
            return;
        }
    };

    {
        if let Ok(mut s) = inner.state.lock()
            && !s.closed
        {
            s.connected = true;
            inner.state_cv.notify_all();
        }
    }

    let mut decoder = BusFrameDecoder::new();
    let mut keep_running = true;

    if !trailing.is_empty() {
        match decoder.push(&trailing) {
            Ok(frames) => {
                for frame in frames {
                    if !inner.handle_incoming_frame(frame) {
                        keep_running = false;
                        break;
                    }
                }
            }
            Err(err) => {
                let _ = inner.send_frame(
                    FrameType::Error,
                    0,
                    &encode_error_payload("invalid_params", err),
                );
                inner.wait_writer_idle(Duration::from_millis(50));
                keep_running = false;
            }
        }
    }

    let mut read_buf = vec![0u8; READ_CHUNK_BYTES];
    while keep_running && !inner.is_closed() {
        match reader.read_chunk(&mut read_buf, None) {
            ReadStatus::Bytes(n) => match decoder.push(&read_buf[..n]) {
                Ok(frames) => {
                    for frame in frames {
                        if !inner.handle_incoming_frame(frame) {
                            keep_running = false;
                            break;
                        }
                    }
                }
                Err(err) => {
                    let _ = inner.send_frame(
                        FrameType::Error,
                        0,
                        &encode_error_payload("invalid_params", err),
                    );
                    inner.wait_writer_idle(Duration::from_millis(50));
                    keep_running = false;
                }
            },
            ReadStatus::TimedOut => continue,
            ReadStatus::Closed => break,
        }
    }

    inner.close_all("helper_disconnected");
    let _ = writer_thread.join();
}
