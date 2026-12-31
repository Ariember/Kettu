//! Generation-scoped Data Lane wire engine and coordinator grounded in
//! `src/shared/remote/data-lane.ts`, `src/remote-host/data-lane.ts`, and
//! `src/shared/remote/stream-mux.ts`.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::keepalive::{KeepaliveAction, KeepaliveState, KeepaliveTimings};
use super::protocol::{
    BYTES_PER_FRAME, ClosingReason, DATA_LANE_FEATURE, KEEPALIVE_VERSION, PortError, PortErrorCode,
    WELCOME_TIMEOUT_MS, Welcome, parse_closing, parse_port_error, parse_safe_u64, parse_welcome,
    ping_json, pong_json, sanitize_json_object, stream_cancel_json, stream_end_json,
};
use super::{ChannelFrame, OutboundFrame};

/// Idle close timeout (ms) when a Data Lane has zero active streams.
pub const DATA_LANE_IDLE_MS: u64 = 60_000;
/// Default initial per-stream receive window (512 KiB).
pub const DEFAULT_STREAM_WINDOW_BYTES: u32 = 512 * 1024;
/// Maximum per-stream receive window / credit increment (2 MiB).
pub const MAX_STREAM_WINDOW_BYTES: u32 = 2 * 1024 * 1024;
/// Maximum concurrent logical streams per Data Lane connection.
pub const MAX_LANE_STREAMS: usize = 128;
/// Maximum UTF-8 serialized byte size of `lane.open.meta` (16 KiB).
pub const MAX_LANE_META_BYTES: usize = 16 * 1024;
/// Conservative fallback send rate limit (2 MiB/s) on non-bulk official relays.
pub const FALLBACK_RATE_LIMIT_BYTES_PER_SEC: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CoreLaneService {
    #[serde(rename = "forward")]
    Forward,
    #[serde(rename = "inbox")]
    Inbox,
    #[serde(rename = "ports")]
    Ports,
    #[serde(rename = "sync")]
    Sync,
    #[serde(rename = "file-transfer")]
    FileTransfer,
}

impl CoreLaneService {
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "forward" => Some(Self::Forward),
            "inbox" => Some(Self::Inbox),
            "ports" => Some(Self::Ports),
            "sync" => Some(Self::Sync),
            "file-transfer" => Some(Self::FileTransfer),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Inbox => "inbox",
            Self::Ports => "ports",
            Self::Sync => "sync",
            Self::FileTransfer => "file-transfer",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum LaneTarget {
    #[serde(rename = "core")]
    Core { service: CoreLaneService },
    #[serde(rename = "plugin", rename_all = "camelCase")]
    Plugin { plugin_id: String, channel: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataLaneRelayPolicy {
    #[serde(rename = "any")]
    Any,
    #[serde(rename = "no-main")]
    NoMain,
    #[serde(rename = "no-community")]
    NoCommunity,
    #[serde(rename = "no-official")]
    NoOfficial,
}

impl DataLaneRelayPolicy {
    /// Picks the stricter of two policies (`NoOfficial > NoCommunity > NoMain > Any`).
    pub const fn stricter(self, other: Self) -> Self {
        match (self, other) {
            (Self::NoOfficial, _) | (_, Self::NoOfficial) => Self::NoOfficial,
            (Self::NoCommunity, _) | (_, Self::NoCommunity) => Self::NoCommunity,
            (Self::NoMain, _) | (_, Self::NoMain) => Self::NoMain,
            _ => Self::Any,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DataLaneControlMessage {
    Open {
        stream: u32,
        target: LaneTarget,
        init_window: u32,
        meta: Option<BTreeMap<String, Value>>,
    },
    Ack {
        stream: u32,
        ok: bool,
        init_window: Option<u32>,
        error: Option<PortError>,
    },
    Credit {
        stream: u32,
        add_bytes: u32,
    },
    StreamEnd {
        stream: u32,
    },
    StreamCancel {
        stream: u32,
        error: Option<PortError>,
    },
}

impl DataLaneControlMessage {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Open {
                stream,
                target,
                init_window,
                meta,
            } => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), Value::String("lane.open".to_string()));
                obj.insert("stream".to_string(), json!(*stream));
                obj.insert(
                    "target".to_string(),
                    serde_json::to_value(target).unwrap_or(Value::Null),
                );
                obj.insert("initWindow".to_string(), json!(*init_window));
                if let Some(meta) = meta {
                    let meta_obj: Map<String, Value> =
                        meta.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    obj.insert("meta".to_string(), Value::Object(meta_obj));
                }
                Value::Object(obj)
            }
            Self::Ack {
                stream,
                ok,
                init_window,
                error,
            } => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), Value::String("lane.ack".to_string()));
                obj.insert("stream".to_string(), json!(*stream));
                obj.insert("ok".to_string(), Value::Bool(*ok));
                if let Some(window) = init_window {
                    obj.insert("initWindow".to_string(), json!(*window));
                }
                if let Some(err) = error {
                    obj.insert("error".to_string(), err.to_json());
                }
                Value::Object(obj)
            }
            Self::Credit { stream, add_bytes } => json!({
                "type": "lane.credit",
                "stream": *stream,
                "addBytes": *add_bytes,
            }),
            Self::StreamEnd { stream } => stream_end_json(*stream),
            Self::StreamCancel { stream, error } => stream_cancel_json(*stream, error.as_ref()),
        }
    }
}

pub fn is_valid_plugin_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && !s.contains("..")
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

pub fn is_valid_channel_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && !s.contains("..")
        && !s.ends_with('/')
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'/' | b'-'))
}

pub fn is_valid_lane_window(bytes: u32) -> bool {
    bytes >= 1 && bytes <= MAX_STREAM_WINDOW_BYTES
}

pub fn parse_lane_stream_id(value: &Value) -> Option<u32> {
    let n = parse_safe_u64(value)?;
    if n >= 1 && n <= u64::from(u32::MAX) {
        Some(n as u32)
    } else {
        None
    }
}

pub fn is_initiator_stream_id(stream: u32) -> bool {
    stream >= 1 && stream % 2 == 1
}

pub fn is_responder_stream_id(stream: u32) -> bool {
    stream >= 2 && stream % 2 == 0
}

pub fn parse_lane_target(value: &Value) -> Option<LaneTarget> {
    let obj = value.as_object()?;
    match obj.get("kind")?.as_str()? {
        "core" => {
            let service = CoreLaneService::from_wire(obj.get("service")?.as_str()?)?;
            Some(LaneTarget::Core { service })
        }
        "plugin" => {
            let plugin_id = obj.get("pluginId")?.as_str()?;
            let channel = obj.get("channel")?.as_str()?;
            if !is_valid_plugin_id(plugin_id) || !is_valid_channel_name(channel) {
                return None;
            }
            Some(LaneTarget::Plugin {
                plugin_id: plugin_id.to_string(),
                channel: channel.to_string(),
            })
        }
        _ => None,
    }
}

fn parse_lane_meta(value: Option<&Value>) -> Result<Option<BTreeMap<String, Value>>, ()> {
    let Some(val) = value else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(())?;
    let encoded = serde_json::to_vec(val).map_err(|_| ())?;
    if encoded.len() > MAX_LANE_META_BYTES {
        return Err(());
    }
    Ok(Some(sanitize_json_object(obj)))
}

fn parse_lane_window_value(value: &Value) -> Option<u32> {
    let n = parse_safe_u64(value)?;
    let bytes = u32::try_from(n).ok()?;
    is_valid_lane_window(bytes).then_some(bytes)
}

/// Strictly parses any Data Lane JSON control message matching `parseDataLaneMessage()`.
pub fn parse_data_lane_message(value: &Value) -> Option<DataLaneControlMessage> {
    let obj = value.as_object()?;
    let msg_type = obj.get("type")?.as_str()?;
    let stream = parse_lane_stream_id(obj.get("stream")?)?;
    match msg_type {
        "lane.open" => {
            let target = parse_lane_target(obj.get("target")?)?;
            let init_window = parse_lane_window_value(obj.get("initWindow")?)?;
            let meta = parse_lane_meta(obj.get("meta")).ok()?;
            Some(DataLaneControlMessage::Open {
                stream,
                target,
                init_window,
                meta,
            })
        }
        "lane.ack" => {
            let ok = obj.get("ok")?.as_bool()?;
            if ok {
                if obj.contains_key("error") {
                    return None;
                }
                let init_window = parse_lane_window_value(obj.get("initWindow")?)?;
                Some(DataLaneControlMessage::Ack {
                    stream,
                    ok: true,
                    init_window: Some(init_window),
                    error: None,
                })
            } else {
                if obj.contains_key("initWindow") {
                    return None;
                }
                let error = match obj.get("error") {
                    None => None,
                    Some(v) => Some(parse_port_error(v)?),
                };
                Some(DataLaneControlMessage::Ack {
                    stream,
                    ok: false,
                    init_window: None,
                    error,
                })
            }
        }
        "lane.credit" => {
            let add_bytes = parse_lane_window_value(obj.get("addBytes")?)?;
            Some(DataLaneControlMessage::Credit { stream, add_bytes })
        }
        "stream.end" => Some(DataLaneControlMessage::StreamEnd { stream }),
        "stream.cancel" => {
            let error = match obj.get("error") {
                None => None,
                Some(v) => Some(parse_port_error(v)?),
            };
            Some(DataLaneControlMessage::StreamCancel { stream, error })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataLaneError {
    NotWelcomed,
    Closed,
    Draining,
    CapacityExceeded,
    InvalidTarget,
    InvalidWindow,
    MetaTooLarge,
    StreamNotFound,
    StreamNotOpen,
    LocalHalfClosed,
    InsufficientSendCredit { available: u32, requested: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub enum DataLaneEvent {
    Welcomed {
        lane_id: u64,
        generation: u64,
        welcome: Welcome,
    },
    StreamOpened {
        lane_id: u64,
        stream: u32,
        send_credit: u32,
    },
    StreamRejected {
        lane_id: u64,
        stream: u32,
        error: PortError,
    },
    StreamBytes {
        lane_id: u64,
        stream: u32,
        data: Vec<u8>,
    },
    StreamCredit {
        lane_id: u64,
        stream: u32,
        added: u32,
        send_credit: u32,
    },
    StreamRemoteEnded {
        lane_id: u64,
        stream: u32,
    },
    StreamClosed {
        lane_id: u64,
        stream: u32,
        error: Option<PortError>,
    },
    Pong {
        lane_id: u64,
        rtt_ms: u64,
    },
    Closing {
        lane_id: u64,
        reason: ClosingReason,
    },
    CloseTransport {
        lane_id: u64,
    },
    Closed {
        lane_id: u64,
        generation: u64,
        reason: Option<ClosingReason>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneStreamPhase {
    Opening,
    Open,
}

#[derive(Debug, Clone)]
struct LaneStreamState {
    phase: LaneStreamPhase,
    send_credit: u32,
    receive_window: u32,
    remote_in_flight: u32,
    uncredited_consumed: u32,
    local_ended: bool,
    remote_ended: bool,
}

/// Sans-I/O client Data Lane wire session bound to one control session generation.
#[derive(Debug)]
pub struct DataLaneSession {
    lane_id: u64,
    generation: u64,
    relay_policy: DataLaneRelayPolicy,
    idle_ms: u64,
    keepalive_timings: KeepaliveTimings,
    welcome: Option<Welcome>,
    welcome_deadline_ms: Option<u64>,
    keepalive: Option<KeepaliveState>,
    idle_deadline_ms: Option<u64>,
    draining: bool,
    closed: bool,
    closing_reason: Option<ClosingReason>,
    next_stream_id: u32,
    streams: HashMap<u32, LaneStreamState>,
    outbound: VecDeque<OutboundFrame>,
    events: VecDeque<DataLaneEvent>,
}

impl DataLaneSession {
    pub fn new(
        lane_id: u64,
        generation: u64,
        relay_policy: DataLaneRelayPolicy,
        keepalive_timings: KeepaliveTimings,
        idle_ms: u64,
        welcome_hello: Value,
        now_ms: u64,
    ) -> Self {
        let mut outbound = VecDeque::new();
        outbound.push_back(OutboundFrame::normal(ChannelFrame::Json(welcome_hello)));
        Self {
            lane_id,
            generation,
            relay_policy,
            idle_ms,
            keepalive_timings,
            welcome: None,
            welcome_deadline_ms: Some(now_ms.saturating_add(WELCOME_TIMEOUT_MS)),
            keepalive: None,
            idle_deadline_ms: None,
            draining: false,
            closed: false,
            closing_reason: None,
            next_stream_id: 1,
            streams: HashMap::new(),
            outbound,
            events: VecDeque::new(),
        }
    }

    pub fn lane_id(&self) -> u64 {
        self.lane_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn relay_policy(&self) -> DataLaneRelayPolicy {
        self.relay_policy
    }

    pub fn welcome(&self) -> Option<&Welcome> {
        self.welcome.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.welcome.is_some() && !self.closed
    }

    pub fn is_draining(&self) -> bool {
        self.draining
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn active_streams(&self) -> usize {
        self.streams.len()
    }

    pub fn send_credit(&self, stream: u32) -> Option<u32> {
        self.streams.get(&stream).map(|s| s.send_credit)
    }

    pub fn drain_outbound(&mut self) -> Vec<OutboundFrame> {
        self.outbound.drain(..).collect()
    }

    pub fn drain_events(&mut self) -> Vec<DataLaneEvent> {
        self.events.drain(..).collect()
    }

    /// Opens a new initiator logical stream (`lane.open`), returning its odd stream ID.
    pub fn open_stream(
        &mut self,
        target: LaneTarget,
        meta: Option<Map<String, Value>>,
        init_window: Option<u32>,
    ) -> Result<u32, DataLaneError> {
        if self.closed {
            return Err(DataLaneError::Closed);
        }
        if self.welcome.is_none() {
            return Err(DataLaneError::NotWelcomed);
        }
        if self.draining {
            return Err(DataLaneError::Draining);
        }
        if self.streams.len() >= MAX_LANE_STREAMS {
            return Err(DataLaneError::CapacityExceeded);
        }
        validate_lane_target(&target)?;
        let window = init_window.unwrap_or(DEFAULT_STREAM_WINDOW_BYTES);
        if !is_valid_lane_window(window) {
            return Err(DataLaneError::InvalidWindow);
        }
        let cleaned_meta = match meta {
            None => None,
            Some(obj) => {
                let encoded = serde_json::to_vec(&Value::Object(obj.clone()))
                    .map_err(|_| DataLaneError::MetaTooLarge)?;
                if encoded.len() > MAX_LANE_META_BYTES {
                    return Err(DataLaneError::MetaTooLarge);
                }
                Some(sanitize_json_object(&obj))
            }
        };
        let stream = self.allocate_stream_id()?;
        self.idle_deadline_ms = None;
        self.streams.insert(
            stream,
            LaneStreamState {
                phase: LaneStreamPhase::Opening,
                send_credit: 0,
                receive_window: window,
                remote_in_flight: 0,
                uncredited_consumed: 0,
                local_ended: false,
                remote_ended: false,
            },
        );
        let msg = DataLaneControlMessage::Open {
            stream,
            target,
            init_window: window,
            meta: cleaned_meta,
        };
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(msg.to_json())));
        Ok(stream)
    }

    /// Writes bytes onto an open stream within its available peer send credit,
    /// slicing into frames no larger than `BYTES_PER_FRAME`.
    pub fn send_bytes(&mut self, stream: u32, data: &[u8]) -> Result<(), DataLaneError> {
        if self.closed {
            return Err(DataLaneError::Closed);
        }
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or(DataLaneError::StreamNotFound)?;
        if state.phase != LaneStreamPhase::Open {
            return Err(DataLaneError::StreamNotOpen);
        }
        if state.local_ended {
            return Err(DataLaneError::LocalHalfClosed);
        }
        if data.len() > state.send_credit as usize {
            return Err(DataLaneError::InsufficientSendCredit {
                available: state.send_credit,
                requested: data.len(),
            });
        }
        state.send_credit -= data.len() as u32;
        for chunk in data.chunks(BYTES_PER_FRAME) {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Bytes {
                    stream,
                    data: chunk.to_vec(),
                }));
        }
        Ok(())
    }

    /// Half-closes the local send direction (`stream.end`).
    pub fn end_stream(&mut self, stream: u32, now_ms: u64) -> Result<(), DataLaneError> {
        if self.closed {
            return Err(DataLaneError::Closed);
        }
        let (should_close, send_end) = {
            let state = self
                .streams
                .get_mut(&stream)
                .ok_or(DataLaneError::StreamNotFound)?;
            if state.local_ended {
                (false, false)
            } else {
                state.local_ended = true;
                (state.remote_ended, true)
            }
        };
        if send_end {
            self.outbound
                .push_back(OutboundFrame::normal(ChannelFrame::Json(stream_end_json(
                    stream,
                ))));
        }
        if should_close {
            self.streams.remove(&stream);
            self.events.push_back(DataLaneEvent::StreamClosed {
                lane_id: self.lane_id,
                stream,
                error: None,
            });
            self.on_active_count_changed(now_ms);
        }
        Ok(())
    }

    /// Cancels a logical stream immediately (`stream.cancel`).
    pub fn cancel_stream(&mut self, stream: u32, error: Option<PortError>, now_ms: u64) -> bool {
        if self.closed || self.streams.remove(&stream).is_none() {
            return false;
        }
        self.outbound
            .push_back(OutboundFrame::normal(ChannelFrame::Json(
                stream_cancel_json(stream, error.as_ref()),
            )));
        self.events.push_back(DataLaneEvent::StreamClosed {
            lane_id: self.lane_id,
            stream,
            error,
        });
        self.on_active_count_changed(now_ms);
        true
    }

    /// Reports consumed inbound bytes for flow control; emits batched `lane.credit`
    /// once accumulated consumption reaches 25% of the stream's receive window.
    pub fn consume_bytes(&mut self, stream: u32, bytes: u32) -> Result<u32, DataLaneError> {
        if self.closed {
            return Err(DataLaneError::Closed);
        }
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or(DataLaneError::StreamNotFound)?;
        state.remote_in_flight = state.remote_in_flight.saturating_sub(bytes);
        state.uncredited_consumed = state.uncredited_consumed.saturating_add(bytes);
        let threshold = (state.receive_window / 4).max(1);
        if state.uncredited_consumed >= threshold {
            let mut granted = 0u32;
            while state.uncredited_consumed > 0 {
                let step = state.uncredited_consumed.min(MAX_STREAM_WINDOW_BYTES);
                state.uncredited_consumed -= step;
                granted = granted.saturating_add(step);
                self.outbound
                    .push_back(OutboundFrame::normal(ChannelFrame::Json(
                        DataLaneControlMessage::Credit {
                            stream,
                            add_bytes: step,
                        }
                        .to_json(),
                    )));
            }
            return Ok(granted);
        }
        Ok(0)
    }

    /// Marks the lane as draining (e.g. after a relay `drain` notice). No new streams
    /// are admitted; closes immediately when `close_if_idle` is true and idle.
    pub fn mark_draining(&mut self, close_if_idle: bool) {
        if self.closed || self.draining {
            return;
        }
        self.draining = true;
        if close_if_idle && self.streams.is_empty() {
            self.close_internal(None);
        }
    }

    /// Explicitly closes the lane and fails all active logical streams.
    pub fn close(&mut self) {
        self.close_internal(None);
    }

    /// Feeds one decrypted channel frame arriving on the Data Lane.
    pub fn on_frame(&mut self, frame: ChannelFrame, now_ms: u64) {
        if self.closed {
            return;
        }
        if let Some(ka) = self.keepalive.as_mut() {
            let rtt = ka.heard(now_ms);
            if let ChannelFrame::Json(ref val) = frame
                && let Some(msg_type) = val.get("type").and_then(Value::as_str)
            {
                if msg_type == "ping" {
                    self.outbound
                        .push_back(OutboundFrame::high(ChannelFrame::Json(pong_json())));
                    return;
                }
                if msg_type == "pong" {
                    if let Some(rtt_ms) = rtt {
                        self.events.push_back(DataLaneEvent::Pong {
                            lane_id: self.lane_id,
                            rtt_ms,
                        });
                    }
                    return;
                }
            }
        }

        match frame {
            ChannelFrame::Json(value) => self.handle_json(value, now_ms),
            ChannelFrame::Bytes { stream, data } => self.handle_bytes(stream, data, now_ms),
        }
    }

    /// Advances welcome timeout, keepalive, and idle timers.
    pub fn poll(&mut self, now_ms: u64) {
        if self.closed {
            return;
        }
        if let Some(deadline) = self.welcome_deadline_ms
            && now_ms >= deadline
        {
            self.close_internal(None);
            return;
        }
        if let Some(ka) = self.keepalive.as_mut() {
            match ka.poll(now_ms) {
                KeepaliveAction::SendPing => {
                    self.outbound
                        .push_back(OutboundFrame::high(ChannelFrame::Json(ping_json())));
                }
                KeepaliveAction::Silent => {
                    self.close_internal(None);
                    return;
                }
                KeepaliveAction::EarlyCompare | KeepaliveAction::None => {}
            }
        }
        if let Some(idle_at) = self.idle_deadline_ms
            && now_ms >= idle_at
            && self.streams.is_empty()
        {
            self.close_internal(None);
        }
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        if self.closed {
            return None;
        }
        let mut best = self.welcome_deadline_ms;
        for candidate in [
            self.keepalive
                .as_ref()
                .and_then(KeepaliveState::next_deadline_ms),
            self.idle_deadline_ms,
        ]
        .into_iter()
        .flatten()
        {
            best = Some(best.map_or(candidate, |cur| cur.min(candidate)));
        }
        best
    }

    fn handle_json(&mut self, value: Value, now_ms: u64) {
        if let Some(reason) = parse_closing(&value) {
            self.closing_reason = Some(reason);
            self.events.push_back(DataLaneEvent::Closing {
                lane_id: self.lane_id,
                reason,
            });
            return;
        }

        if self.welcome.is_none() {
            let Some(welcome) = parse_welcome(&value) else {
                self.close_internal(None);
                return;
            };
            if !welcome.has_feature(DATA_LANE_FEATURE) {
                self.close_internal(None);
                return;
            }
            self.welcome_deadline_ms = None;
            if welcome.protocol >= KEEPALIVE_VERSION {
                self.keepalive = Some(KeepaliveState::new(self.keepalive_timings, now_ms));
            }
            self.welcome = Some(welcome.clone());
            self.events.push_back(DataLaneEvent::Welcomed {
                lane_id: self.lane_id,
                generation: self.generation,
                welcome,
            });
            self.arm_idle_timer(now_ms);
            return;
        }

        let Some(msg) = parse_data_lane_message(&value) else {
            // If peer sent a malformed lane.open with a valid stream ID, reply with unsupported ack.
            if let Some(obj) = value.as_object()
                && obj.get("type").and_then(Value::as_str) == Some("lane.open")
                && let Some(stream) = obj.get("stream").and_then(parse_lane_stream_id)
            {
                let ack = DataLaneControlMessage::Ack {
                    stream,
                    ok: false,
                    init_window: None,
                    error: Some(PortError::new(
                        PortErrorCode::Unsupported,
                        "Unsupported data lane open request",
                    )),
                };
                self.outbound
                    .push_back(OutboundFrame::normal(ChannelFrame::Json(ack.to_json())));
            }
            return;
        };

        match msg {
            DataLaneControlMessage::Ack {
                stream,
                ok,
                init_window,
                error,
            } => {
                let Some(state) = self.streams.get_mut(&stream) else {
                    return;
                };
                if state.phase != LaneStreamPhase::Opening {
                    return;
                }
                if ok {
                    let credit = init_window.unwrap_or(0);
                    state.phase = LaneStreamPhase::Open;
                    state.send_credit = credit;
                    self.events.push_back(DataLaneEvent::StreamOpened {
                        lane_id: self.lane_id,
                        stream,
                        send_credit: credit,
                    });
                } else {
                    self.streams.remove(&stream);
                    let err = error.unwrap_or_else(|| {
                        PortError::unavailable("Peer rejected data lane stream")
                    });
                    self.events.push_back(DataLaneEvent::StreamRejected {
                        lane_id: self.lane_id,
                        stream,
                        error: err,
                    });
                    self.on_active_count_changed(now_ms);
                }
            }
            DataLaneControlMessage::Credit { stream, add_bytes } => {
                let Some(state) = self.streams.get_mut(&stream) else {
                    return;
                };
                if state.phase != LaneStreamPhase::Open {
                    return;
                }
                state.send_credit = state.send_credit.saturating_add(add_bytes);
                self.events.push_back(DataLaneEvent::StreamCredit {
                    lane_id: self.lane_id,
                    stream,
                    added: add_bytes,
                    send_credit: state.send_credit,
                });
            }
            DataLaneControlMessage::StreamEnd { stream } => {
                let should_close = {
                    let Some(state) = self.streams.get_mut(&stream) else {
                        return;
                    };
                    if state.remote_ended {
                        return;
                    }
                    state.remote_ended = true;
                    state.local_ended
                };
                self.events.push_back(DataLaneEvent::StreamRemoteEnded {
                    lane_id: self.lane_id,
                    stream,
                });
                if should_close {
                    self.streams.remove(&stream);
                    self.events.push_back(DataLaneEvent::StreamClosed {
                        lane_id: self.lane_id,
                        stream,
                        error: None,
                    });
                    self.on_active_count_changed(now_ms);
                }
            }
            DataLaneControlMessage::StreamCancel { stream, error } => {
                if self.streams.remove(&stream).is_some() {
                    self.events.push_back(DataLaneEvent::StreamClosed {
                        lane_id: self.lane_id,
                        stream,
                        error,
                    });
                    self.on_active_count_changed(now_ms);
                }
            }
            DataLaneControlMessage::Open { stream, .. } => {
                // Client initiator lanes do not accept inbound responder-opened streams.
                let ack = DataLaneControlMessage::Ack {
                    stream,
                    ok: false,
                    init_window: None,
                    error: Some(PortError::new(
                        PortErrorCode::Unsupported,
                        "Client data lane does not accept inbound streams",
                    )),
                };
                self.outbound
                    .push_back(OutboundFrame::normal(ChannelFrame::Json(ack.to_json())));
            }
        }
    }

    fn handle_bytes(&mut self, stream: u32, data: Vec<u8>, now_ms: u64) {
        let overflow = {
            let Some(state) = self.streams.get_mut(&stream) else {
                return;
            };
            if state.phase != LaneStreamPhase::Open || state.remote_ended {
                return;
            }
            let next = state
                .remote_in_flight
                .checked_add(u32::try_from(data.len()).unwrap_or(u32::MAX));
            match next {
                Some(total) if total <= state.receive_window => {
                    state.remote_in_flight = total;
                    false
                }
                _ => true,
            }
        };
        if overflow {
            let err = PortError::new(
                PortErrorCode::InvalidParams,
                "Peer exceeded data lane stream receive window",
            );
            self.cancel_stream(stream, Some(err), now_ms);
            return;
        }
        self.events.push_back(DataLaneEvent::StreamBytes {
            lane_id: self.lane_id,
            stream,
            data,
        });
    }

    fn allocate_stream_id(&mut self) -> Result<u32, DataLaneError> {
        let id = self.next_stream_id;
        if !is_initiator_stream_id(id) || self.streams.contains_key(&id) {
            return Err(DataLaneError::CapacityExceeded);
        }
        self.next_stream_id = id.checked_add(2).unwrap_or(0);
        Ok(id)
    }

    fn on_active_count_changed(&mut self, now_ms: u64) {
        if self.closed {
            return;
        }
        if !self.streams.is_empty() {
            self.idle_deadline_ms = None;
            return;
        }
        if self.draining {
            self.close_internal(None);
            return;
        }
        self.arm_idle_timer(now_ms);
    }

    fn arm_idle_timer(&mut self, now_ms: u64) {
        if !self.closed && self.streams.is_empty() && self.idle_deadline_ms.is_none() {
            self.idle_deadline_ms = Some(now_ms.saturating_add(self.idle_ms));
        }
    }

    fn close_internal(&mut self, explicit_reason: Option<ClosingReason>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.welcome_deadline_ms = None;
        self.idle_deadline_ms = None;
        if let Some(ka) = self.keepalive.as_mut() {
            ka.stop();
        }
        let reason = explicit_reason.or(self.closing_reason);
        let err_code = match reason {
            Some(ClosingReason::Removed | ClosingReason::OtherAccount) => PortErrorCode::Forbidden,
            _ => PortErrorCode::Unavailable,
        };
        let stream_ids: Vec<u32> = self.streams.keys().copied().collect();
        self.streams.clear();
        for stream in stream_ids {
            self.events.push_back(DataLaneEvent::StreamClosed {
                lane_id: self.lane_id,
                stream,
                error: Some(PortError::new(err_code, "Data lane closed")),
            });
        }
        self.events.push_back(DataLaneEvent::CloseTransport {
            lane_id: self.lane_id,
        });
        self.events.push_back(DataLaneEvent::Closed {
            lane_id: self.lane_id,
            generation: self.generation,
            reason,
        });
    }
}

fn validate_lane_target(target: &LaneTarget) -> Result<(), DataLaneError> {
    match target {
        LaneTarget::Core { .. } => Ok(()),
        LaneTarget::Plugin { plugin_id, channel } => {
            if is_valid_plugin_id(plugin_id) && is_valid_channel_name(channel) {
                Ok(())
            } else {
                Err(DataLaneError::InvalidTarget)
            }
        }
    }
}

/// Generation-scoped coordinator tracking active and draining Data Lanes for one host.
#[derive(Debug, Default)]
pub struct DataLaneCoordinator {
    next_lane_id: u64,
    lanes: BTreeMap<u64, DataLaneSession>,
}

impl DataLaneCoordinator {
    pub fn new() -> Self {
        Self {
            next_lane_id: 1,
            lanes: BTreeMap::new(),
        }
    }

    pub fn open_lane(
        &mut self,
        generation: u64,
        policy: DataLaneRelayPolicy,
        keepalive_timings: KeepaliveTimings,
        idle_ms: u64,
        hello: Value,
        now_ms: u64,
    ) -> u64 {
        let lane_id = self.next_lane_id.max(1);
        self.next_lane_id = lane_id.saturating_add(1);
        let lane = DataLaneSession::new(
            lane_id,
            generation,
            policy,
            keepalive_timings,
            idle_ms,
            hello,
            now_ms,
        );
        self.lanes.insert(lane_id, lane);
        lane_id
    }

    pub fn get(&self, lane_id: u64) -> Option<&DataLaneSession> {
        self.lanes.get(&lane_id)
    }

    pub fn get_mut(&mut self, lane_id: u64) -> Option<&mut DataLaneSession> {
        self.lanes.get_mut(&lane_id)
    }

    pub fn active_count(&self) -> usize {
        self.lanes.values().filter(|lane| !lane.is_closed()).count()
    }

    pub fn active_stream_count(&self) -> usize {
        self.lanes
            .values()
            .map(DataLaneSession::active_streams)
            .sum()
    }

    pub fn lane_ids(&self) -> Vec<u64> {
        self.lanes.keys().copied().collect()
    }

    /// Closes all data lanes belonging to `generation` (e.g. on control session loss/disconnect).
    pub fn close_generation(&mut self, generation: u64) -> Vec<DataLaneEvent> {
        let mut events = Vec::new();
        for lane in self.lanes.values_mut() {
            if lane.generation() == generation {
                lane.close();
                events.extend(lane.drain_events());
            }
        }
        self.lanes.retain(|_, lane| !lane.is_closed());
        events
    }

    /// Closes every tracked data lane.
    pub fn close_all(&mut self) -> Vec<DataLaneEvent> {
        let mut events = Vec::new();
        for lane in self.lanes.values_mut() {
            lane.close();
            events.extend(lane.drain_events());
        }
        self.lanes.clear();
        events
    }

    /// Advances timers across all lanes and prunes closed lanes after draining their events.
    pub fn poll(&mut self, now_ms: u64) -> Vec<DataLaneEvent> {
        let mut events = Vec::new();
        for lane in self.lanes.values_mut() {
            lane.poll(now_ms);
            events.extend(lane.drain_events());
        }
        self.lanes.retain(|_, lane| !lane.is_closed());
        events
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.lanes
            .values()
            .filter_map(DataLaneSession::next_deadline_ms)
            .min()
    }

    pub fn remove_closed(&mut self) {
        self.lanes.retain(|_, lane| !lane.is_closed());
    }
}
