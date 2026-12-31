//! Pending request table, wire ID mapping, resume replay, cancellation, and
//! streamed response / `$stream` download reassembly mirroring
//! `src/remote-host/link-requests.ts`.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde_json::{Value, json};

use crate::transport::codec::inflate_raw_bytes;
use crate::transport::transfer::{ByteAssembler, MAX_ASSEMBLER_BYTES, TransferError};

use super::protocol::{
    MAX_CHANNEL_MESSAGE_BYTES, PortError, PortErrorCode, parse_port_error, parse_safe_u64,
    stream_cancel_json,
};

pub const DEFAULT_MAX_IN_FLIGHT: usize = 256;
pub const MAX_CONCURRENT_DOWNLOADS: usize = 64;
const MAX_REF_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseEncoding {
    Plain,
    Deflate,
}

#[derive(Debug, Clone)]
pub struct PendingRequest {
    pub caller_id: i64,
    pub method: String,
    pub params: Value,
    pub wire_id: Option<u64>,
    pub timeout_at_ms: Option<u64>,
}

#[derive(Debug)]
struct AwaitedResponse {
    caller_id: i64,
    result: Option<Value>,
    streams: Vec<u32>,
    remaining: usize,
    collected: BTreeMap<u32, Vec<u8>>,
}

#[derive(Debug)]
enum DownloadKind {
    StreamedResponse { encoding: ResponseEncoding },
    FieldStream,
}

#[derive(Debug)]
struct ActiveDownload {
    caller_id: i64,
    kind: DownloadKind,
    assembler: ByteAssembler,
}

#[derive(Debug, PartialEq)]
pub enum RequestEvent {
    Response {
        id: i64,
        result: Value,
    },
    ResponseWithStreams {
        id: i64,
        result: Value,
        streams: BTreeMap<u32, Vec<u8>>,
    },
    Error {
        id: i64,
        error: PortError,
    },
}

#[derive(Debug, PartialEq)]
pub enum RequestInboundOutcome {
    /// Consumed by the request table; emits zero or more events and outbound control JSON.
    Handled {
        events: Vec<RequestEvent>,
        outbound_json: Vec<Value>,
    },
    /// Message did not belong to an active request or request-owned stream.
    Unmatched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestSubmitError {
    InvalidId,
    DuplicateId,
    InvalidMethod,
    CapacityExceeded,
}

/// Bounded pending RPC table with caller-id <-> wire-id remapping, resume replay,
/// cancellation, timeouts, and streamed response / field reassembly.
#[derive(Debug)]
pub struct RequestTable {
    max_in_flight: usize,
    attached: bool,
    next_wire: u64,
    order: VecDeque<i64>,
    outgoing: HashMap<i64, PendingRequest>,
    by_wire: HashMap<u64, i64>,
    downloads: HashMap<u32, ActiveDownload>,
    awaited: HashMap<i64, AwaitedResponse>,
}

impl RequestTable {
    pub fn new(max_in_flight: usize) -> Self {
        Self {
            max_in_flight: max_in_flight.max(1),
            attached: false,
            next_wire: 1,
            order: VecDeque::new(),
            outgoing: HashMap::new(),
            by_wire: HashMap::new(),
            downloads: HashMap::new(),
            awaited: HashMap::new(),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.outgoing.len()
    }

    pub fn external_pending_count(&self) -> usize {
        self.outgoing.keys().filter(|&&id| id > 0).count()
    }

    pub fn active_download_count(&self) -> usize {
        self.downloads.len()
    }

    /// True while attached and waiting on any RPC response or active download stream.
    pub fn is_waiting(&self) -> bool {
        self.attached && (!self.outgoing.is_empty() || !self.downloads.is_empty())
    }

    pub fn contains(&self, caller_id: i64) -> bool {
        self.outgoing.contains_key(&caller_id) || self.awaited.contains_key(&caller_id)
    }

    /// Inserts a request and, if currently attached, immediately assigns a monotonic
    /// wire ID and returns the JSON frame to transmit.
    pub fn submit(
        &mut self,
        caller_id: i64,
        method: String,
        params: Value,
        timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<(Option<u64>, Option<Value>), RequestSubmitError> {
        if caller_id == 0 {
            return Err(RequestSubmitError::InvalidId);
        }
        if method.is_empty() || method.len() > 128 {
            return Err(RequestSubmitError::InvalidMethod);
        }
        if self.contains(caller_id) {
            return Err(RequestSubmitError::DuplicateId);
        }
        if self.outgoing.len().saturating_add(self.awaited.len()) >= self.max_in_flight {
            return Err(RequestSubmitError::CapacityExceeded);
        }
        let timeout_at_ms = timeout_ms.map(|ms| now_ms.saturating_add(ms));
        let mut req = PendingRequest {
            caller_id,
            method,
            params,
            wire_id: None,
            timeout_at_ms,
        };
        let mut outbound = None;
        let mut assigned_wire = None;
        if self.attached {
            let wire_id = self.allocate_wire_id();
            req.wire_id = Some(wire_id);
            self.by_wire.insert(wire_id, caller_id);
            outbound = Some(encode_request_json(wire_id, &req.method, &req.params));
            assigned_wire = Some(wire_id);
        }
        self.order.push_back(caller_id);
        self.outgoing.insert(caller_id, req);
        Ok((assigned_wire, outbound))
    }

    /// Attaches to an open session and replays every request the host has not read yet
    /// (`wire_id.is_none()` or `wire_id > host_read_request`).
    pub fn attach(&mut self, host_read_request: u64) -> Vec<Value> {
        self.attached = true;
        let mut frames = Vec::new();
        let ids: Vec<i64> = self.order.iter().copied().collect();
        for caller_id in ids {
            let Some(req) = self.outgoing.get_mut(&caller_id) else {
                continue;
            };
            if req.wire_id.is_some_and(|wire| wire <= host_read_request) {
                continue;
            }
            if let Some(old_wire) = req.wire_id.take() {
                self.by_wire.remove(&old_wire);
            }
            let wire_id = self.next_wire;
            self.next_wire = self.next_wire.saturating_add(1);
            req.wire_id = Some(wire_id);
            self.by_wire.insert(wire_id, caller_id);
            frames.push(encode_request_json(wire_id, &req.method, &req.params));
        }
        frames
    }

    /// Detaches from a dropped connection while preserving pending requests for resume.
    pub fn detach(&mut self) {
        self.attached = false;
    }

    /// Fails all pending requests and resets wire IDs and downloads when the session is lost.
    pub fn lose(&mut self, error: PortError) -> Vec<RequestEvent> {
        self.attached = false;
        self.next_wire = 1;
        let mut events = Vec::new();
        while let Some(caller_id) = self.order.pop_front() {
            if self.outgoing.remove(&caller_id).is_some() {
                events.push(RequestEvent::Error {
                    id: caller_id,
                    error: error.clone(),
                });
            }
        }
        let awaited_ids: Vec<i64> = self.awaited.keys().copied().collect();
        for caller_id in awaited_ids {
            if self.awaited.remove(&caller_id).is_some() {
                events.push(RequestEvent::Error {
                    id: caller_id,
                    error: error.clone(),
                });
            }
        }
        self.by_wire.clear();
        for download in self.downloads.values_mut() {
            download.assembler.reset();
        }
        self.downloads.clear();
        events
    }

    /// Cancels a pending request or in-flight download by `caller_id`.
    /// Returns `(cancelled, stream_cancel_frames)`.
    pub fn cancel(&mut self, caller_id: i64) -> (bool, Vec<Value>) {
        let mut found = false;
        let mut cancels = Vec::new();
        if let Some(req) = self.outgoing.remove(&caller_id) {
            found = true;
            if let Some(wire_id) = req.wire_id {
                self.by_wire.remove(&wire_id);
            }
            self.order.retain(|&id| id != caller_id);
        }
        if let Some(awaited) = self.awaited.remove(&caller_id) {
            found = true;
            for stream in awaited.streams {
                if let Some(mut dl) = self.downloads.remove(&stream) {
                    dl.assembler.reset();
                    cancels.push(stream_cancel_json(stream, None));
                }
            }
        }
        (found, cancels)
    }

    /// Expires requests whose deadline has elapsed, returning error events and stream cancels.
    pub fn poll_timeouts(&mut self, now_ms: u64) -> (Vec<RequestEvent>, Vec<Value>) {
        let expired: Vec<i64> = self
            .order
            .iter()
            .copied()
            .filter(|id| {
                self.outgoing
                    .get(id)
                    .and_then(|req| req.timeout_at_ms)
                    .is_some_and(|deadline| now_ms >= deadline)
            })
            .collect();
        let mut events = Vec::new();
        let mut cancels = Vec::new();
        for caller_id in expired {
            let (removed, mut stream_cancels) = self.cancel(caller_id);
            cancels.append(&mut stream_cancels);
            if removed {
                events.push(RequestEvent::Error {
                    id: caller_id,
                    error: PortError::timeout("Request timed out"),
                });
            }
        }
        (events, cancels)
    }

    /// Returns the earliest request timeout timestamp, if any.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.outgoing
            .values()
            .filter_map(|req| req.timeout_at_ms)
            .min()
    }

    /// Handles incoming host-protocol JSON messages that may belong to pending requests.
    pub fn on_json(&mut self, value: &Value) -> RequestInboundOutcome {
        let Some(obj) = value.as_object() else {
            return RequestInboundOutcome::Unmatched;
        };
        let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
            return RequestInboundOutcome::Unmatched;
        };
        match msg_type {
            "response" | "error" => self.handle_answered(obj, msg_type),
            "response.stream" => self.handle_streamed_response(obj),
            "stream.end" => self.handle_stream_end(obj),
            "stream.cancel" => self.handle_stream_cancel(obj),
            _ => RequestInboundOutcome::Unmatched,
        }
    }

    /// Feeds incoming binary stream bytes into a tracked download assembler.
    pub fn on_bytes(&mut self, stream: u32, data: &[u8]) -> RequestInboundOutcome {
        let Some(download) = self.downloads.get_mut(&stream) else {
            return RequestInboundOutcome::Unmatched;
        };
        let caller_id = download.caller_id;
        match download.assembler.push(data) {
            Ok(_) => RequestInboundOutcome::Handled {
                events: Vec::new(),
                outbound_json: Vec::new(),
            },
            Err(TransferError::SizeOverflow) => {
                let (events, outbound_json) = self.fail_awaited(
                    caller_id,
                    PortError::internal("The host sent more bytes than it said"),
                );
                RequestInboundOutcome::Handled {
                    events,
                    outbound_json,
                }
            }
            Err(_) => {
                let (events, outbound_json) = self.fail_awaited(
                    caller_id,
                    PortError::internal("Failed to buffer incoming stream bytes"),
                );
                RequestInboundOutcome::Handled {
                    events,
                    outbound_json,
                }
            }
        }
    }

    fn allocate_wire_id(&mut self) -> u64 {
        let id = self.next_wire;
        self.next_wire = self.next_wire.saturating_add(1);
        id
    }

    fn take_by_wire(&mut self, wire_id: u64) -> Option<PendingRequest> {
        let caller_id = self.by_wire.remove(&wire_id)?;
        self.order.retain(|&id| id != caller_id);
        self.outgoing.remove(&caller_id)
    }

    fn handle_answered(
        &mut self,
        obj: &serde_json::Map<String, Value>,
        msg_type: &str,
    ) -> RequestInboundOutcome {
        let Some(wire_id) = obj.get("id").and_then(parse_safe_u64) else {
            return RequestInboundOutcome::Unmatched;
        };
        let Some(req) = self.take_by_wire(wire_id) else {
            return RequestInboundOutcome::Unmatched;
        };
        if msg_type == "error" {
            let error = obj
                .get("error")
                .and_then(parse_port_error)
                .unwrap_or_else(|| PortError::internal("Malformed host error response"));
            return RequestInboundOutcome::Handled {
                events: vec![RequestEvent::Error {
                    id: req.caller_id,
                    error,
                }],
                outbound_json: Vec::new(),
            };
        }

        let result = obj.get("result").cloned().unwrap_or(Value::Null);
        let mut refs = Vec::new();
        collect_stream_refs(&result, 0, &mut refs);
        if refs.is_empty() {
            return RequestInboundOutcome::Handled {
                events: vec![RequestEvent::Response {
                    id: req.caller_id,
                    result,
                }],
                outbound_json: Vec::new(),
            };
        }

        let mut registered: Vec<u32> = Vec::with_capacity(refs.len());
        let mut failed = false;
        for (stream_id, size) in refs {
            if self.downloads.len() >= MAX_CONCURRENT_DOWNLOADS
                || self.downloads.contains_key(&stream_id)
            {
                failed = true;
                registered.push(stream_id);
                break;
            }
            match usize::try_from(size)
                .ok()
                .and_then(|sz| ByteAssembler::new(sz, MAX_ASSEMBLER_BYTES).ok())
            {
                Some(assembler) => {
                    self.downloads.insert(
                        stream_id,
                        ActiveDownload {
                            caller_id: req.caller_id,
                            kind: DownloadKind::FieldStream,
                            assembler,
                        },
                    );
                    registered.push(stream_id);
                }
                None => {
                    failed = true;
                    registered.push(stream_id);
                    break;
                }
            }
        }
        if failed {
            let mut cancels = Vec::new();
            for stream_id in registered {
                if let Some(mut dl) = self.downloads.remove(&stream_id) {
                    dl.assembler.reset();
                }
                cancels.push(stream_cancel_json(stream_id, None));
            }
            return RequestInboundOutcome::Handled {
                events: vec![RequestEvent::Error {
                    id: req.caller_id,
                    error: PortError::internal("The host sent an invalid streamed field size"),
                }],
                outbound_json: cancels,
            };
        }

        let remaining = registered.len();
        self.awaited.insert(
            req.caller_id,
            AwaitedResponse {
                caller_id: req.caller_id,
                result: Some(result),
                streams: registered,
                remaining,
                collected: BTreeMap::new(),
            },
        );
        RequestInboundOutcome::Handled {
            events: Vec::new(),
            outbound_json: Vec::new(),
        }
    }

    fn handle_streamed_response(
        &mut self,
        obj: &serde_json::Map<String, Value>,
    ) -> RequestInboundOutcome {
        let Some(wire_id) = obj.get("id").and_then(parse_safe_u64) else {
            return RequestInboundOutcome::Unmatched;
        };
        let Some(req) = self.take_by_wire(wire_id) else {
            return RequestInboundOutcome::Unmatched;
        };
        let stream_u64 = obj.get("stream").and_then(parse_safe_u64);
        let valid_stream = stream_u64.and_then(|s| {
            if s >= 1 && s <= u64::from(u32::MAX) {
                Some(s as u32)
            } else {
                None
            }
        });
        let size_usize = obj
            .get("size")
            .and_then(parse_safe_u64)
            .and_then(|s| usize::try_from(s).ok())
            .filter(|&s| s <= MAX_CHANNEL_MESSAGE_BYTES);
        let encoding = match obj.get("encoding") {
            None => Some(ResponseEncoding::Plain),
            Some(Value::String(s)) if s == "deflate" => Some(ResponseEncoding::Deflate),
            _ => None,
        };

        let (Some(stream_id), Some(size), Some(encoding)) = (valid_stream, size_usize, encoding)
        else {
            let mut cancels = Vec::new();
            if let Some(stream_id) = valid_stream {
                cancels.push(stream_cancel_json(stream_id, None));
            }
            return RequestInboundOutcome::Handled {
                events: vec![RequestEvent::Error {
                    id: req.caller_id,
                    error: PortError::internal("The host sent an invalid streamed response header"),
                }],
                outbound_json: cancels,
            };
        };

        if self.downloads.len() >= MAX_CONCURRENT_DOWNLOADS
            || self.downloads.contains_key(&stream_id)
        {
            return RequestInboundOutcome::Handled {
                events: vec![RequestEvent::Error {
                    id: req.caller_id,
                    error: PortError::internal("Too many concurrent response streams"),
                }],
                outbound_json: vec![stream_cancel_json(stream_id, None)],
            };
        }

        let Ok(assembler) = ByteAssembler::new(size, MAX_CHANNEL_MESSAGE_BYTES) else {
            return RequestInboundOutcome::Handled {
                events: vec![RequestEvent::Error {
                    id: req.caller_id,
                    error: PortError::internal("The host sent an invalid streamed response size"),
                }],
                outbound_json: vec![stream_cancel_json(stream_id, None)],
            };
        };

        self.downloads.insert(
            stream_id,
            ActiveDownload {
                caller_id: req.caller_id,
                kind: DownloadKind::StreamedResponse { encoding },
                assembler,
            },
        );
        self.awaited.insert(
            req.caller_id,
            AwaitedResponse {
                caller_id: req.caller_id,
                result: None,
                streams: vec![stream_id],
                remaining: 1,
                collected: BTreeMap::new(),
            },
        );
        RequestInboundOutcome::Handled {
            events: Vec::new(),
            outbound_json: Vec::new(),
        }
    }

    fn handle_stream_end(&mut self, obj: &serde_json::Map<String, Value>) -> RequestInboundOutcome {
        let Some(stream_u64) = obj.get("stream").and_then(parse_safe_u64) else {
            return RequestInboundOutcome::Unmatched;
        };
        let Ok(stream_id) = u32::try_from(stream_u64) else {
            return RequestInboundOutcome::Unmatched;
        };
        let Some(mut download) = self.downloads.remove(&stream_id) else {
            return RequestInboundOutcome::Unmatched;
        };
        let caller_id = download.caller_id;
        let assembled = match download.assembler.finish() {
            Ok(bytes) => bytes,
            Err(TransferError::SizeMismatch { .. }) => {
                let (events, outbound_json) =
                    self.fail_awaited(caller_id, PortError::internal("remote.streamShort"));
                return RequestInboundOutcome::Handled {
                    events,
                    outbound_json,
                };
            }
            Err(_) => {
                let (events, outbound_json) = self.fail_awaited(
                    caller_id,
                    PortError::internal("Failed to finalize incoming stream bytes"),
                );
                return RequestInboundOutcome::Handled {
                    events,
                    outbound_json,
                };
            }
        };

        match download.kind {
            DownloadKind::StreamedResponse { encoding } => {
                self.awaited.remove(&caller_id);
                let plain = match encoding {
                    ResponseEncoding::Plain => assembled,
                    ResponseEncoding::Deflate => {
                        match inflate_raw_bytes(&assembled, MAX_CHANNEL_MESSAGE_BYTES) {
                            Ok(Some(bytes)) => bytes,
                            Ok(None) | Err(_) => {
                                return RequestInboundOutcome::Handled {
                                    events: vec![RequestEvent::Error {
                                        id: caller_id,
                                        error: PortError::internal(
                                            "The streamed response could not be decoded",
                                        ),
                                    }],
                                    outbound_json: Vec::new(),
                                };
                            }
                        }
                    }
                };
                match std::str::from_utf8(&plain)
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                {
                    Some(result) => RequestInboundOutcome::Handled {
                        events: vec![RequestEvent::Response {
                            id: caller_id,
                            result,
                        }],
                        outbound_json: Vec::new(),
                    },
                    None => RequestInboundOutcome::Handled {
                        events: vec![RequestEvent::Error {
                            id: caller_id,
                            error: PortError::internal(
                                "The streamed response could not be decoded",
                            ),
                        }],
                        outbound_json: Vec::new(),
                    },
                }
            }
            DownloadKind::FieldStream => {
                let Some(awaited) = self.awaited.get_mut(&caller_id) else {
                    return RequestInboundOutcome::Handled {
                        events: Vec::new(),
                        outbound_json: Vec::new(),
                    };
                };
                awaited.collected.insert(stream_id, assembled);
                awaited.remaining = awaited.remaining.saturating_sub(1);
                if awaited.remaining == 0 {
                    let finished = self.awaited.remove(&caller_id).unwrap();
                    return RequestInboundOutcome::Handled {
                        events: vec![RequestEvent::ResponseWithStreams {
                            id: finished.caller_id,
                            result: finished.result.unwrap_or(Value::Null),
                            streams: finished.collected,
                        }],
                        outbound_json: Vec::new(),
                    };
                }
                RequestInboundOutcome::Handled {
                    events: Vec::new(),
                    outbound_json: Vec::new(),
                }
            }
        }
    }

    fn handle_stream_cancel(
        &mut self,
        obj: &serde_json::Map<String, Value>,
    ) -> RequestInboundOutcome {
        let Some(stream_u64) = obj.get("stream").and_then(parse_safe_u64) else {
            return RequestInboundOutcome::Unmatched;
        };
        let Ok(stream_id) = u32::try_from(stream_u64) else {
            return RequestInboundOutcome::Unmatched;
        };
        let Some(mut download) = self.downloads.remove(&stream_id) else {
            return RequestInboundOutcome::Unmatched;
        };
        download.assembler.reset();
        let error = obj
            .get("error")
            .and_then(parse_port_error)
            .unwrap_or_else(|| PortError::new(PortErrorCode::Internal, "remote.streamGivenUp"));
        let (events, outbound_json) = self.fail_awaited(download.caller_id, error);
        RequestInboundOutcome::Handled {
            events,
            outbound_json,
        }
    }

    fn fail_awaited(
        &mut self,
        caller_id: i64,
        error: PortError,
    ) -> (Vec<RequestEvent>, Vec<Value>) {
        let mut cancels = Vec::new();
        if let Some(awaited) = self.awaited.remove(&caller_id) {
            for stream_id in awaited.streams {
                if let Some(mut dl) = self.downloads.remove(&stream_id) {
                    dl.assembler.reset();
                    cancels.push(stream_cancel_json(stream_id, None));
                }
            }
        }
        (
            vec![RequestEvent::Error {
                id: caller_id,
                error,
            }],
            cancels,
        )
    }
}

fn encode_request_json(wire_id: u64, method: &str, params: &Value) -> Value {
    json!({
        "type": "request",
        "id": wire_id,
        "method": method,
        "params": params,
    })
}

/// Finds `{ "$stream": u32, "size": u64 }` download descriptors inside a response result.
fn collect_stream_refs(value: &Value, depth: usize, out: &mut Vec<(u32, u64)>) {
    if depth >= MAX_REF_DEPTH {
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                collect_stream_refs(item, depth + 1, out);
            }
        }
        Value::Object(map) => {
            if map.len() == 2
                && let (Some(stream_v), Some(size_v)) = (map.get("$stream"), map.get("size"))
                && let (Some(stream_u64), Some(size)) =
                    (parse_safe_u64(stream_v), parse_safe_u64(size_v))
                && stream_u64 >= 1
                && stream_u64 <= u64::from(u32::MAX)
            {
                out.push((stream_u64 as u32, size));
                return;
            }
            for item in map.values() {
                collect_stream_refs(item, depth + 1, out);
            }
        }
        _ => {}
    }
}
