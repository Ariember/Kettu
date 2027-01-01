//! Binary framing and message validation for the local Tier 3 PluginStreamBus v1
//! protocol (`src/shared/plugin-stream-bus.ts`) and Remote Desktop `rd/control`
//! framing (`src/shared/remote-desktop.ts`).

use std::collections::HashSet;
use std::sync::atomic::{Ordering, compiler_fence};

use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;

use super::super::parse::MAX_SAFE_INTEGER;

pub(super) const PLUGIN_STREAM_BUS_PROTOCOL_VERSION: u8 = 1;
pub(super) const PLUGIN_STREAM_TOKEN_BYTES: usize = 32;
pub(super) const PLUGIN_STREAM_FRAME_HEADER_BYTES: usize = 12;
pub(super) const PLUGIN_STREAM_FRAME_MAGIC_0: u8 = 0x4b; // 'K'
pub(super) const PLUGIN_STREAM_FRAME_MAGIC_1: u8 = 0x53; // 'S'

pub(super) const MAX_BUS_FRAME_PAYLOAD_BYTES: usize = 256 * 1024;
pub(super) const MAX_BUS_CONTROL_PAYLOAD_BYTES: usize = 32 * 1024;
pub(super) const MAX_LANE_META_BYTES: usize = 16 * 1024;
pub(super) const DEFAULT_STREAM_WINDOW_BYTES: u32 = 512 * 1024;
pub(super) const MAX_STREAM_WINDOW_BYTES: u32 = 2 * 1024 * 1024;
pub(super) const MAX_LANE_STREAMS: usize = 128;

pub(super) const CONTROL_INIT_WINDOW: u32 = 262_144;
pub(super) const VIDEO_INIT_WINDOW: u32 = 1_048_576;

pub(super) const REMOTE_DESKTOP_CONTROL_CHANNEL: &str = "rd/control";
pub(super) const REMOTE_DESKTOP_VIDEO_CHANNEL: &str = "rd/video";
pub(super) const REMOTE_DESKTOP_CONTROL_HEADER_BYTES: usize = 4;
pub(super) const REMOTE_DESKTOP_MAX_CONTROL_MESSAGE_BYTES: usize = 65_536;
pub(super) const REMOTE_DESKTOP_MAX_DISPLAY_INDEX: u64 = 15;
pub(super) const REMOTE_DESKTOP_MAX_TEXT_BYTES: usize = 4_096;

const MAX_BUS_DECODER_BUFFER_BYTES: usize =
    PLUGIN_STREAM_FRAME_HEADER_BYTES + MAX_BUS_FRAME_PAYLOAD_BYTES + 64 * 1024;
const MAX_RD_CONTROL_DECODER_BUFFER_BYTES: usize =
    REMOTE_DESKTOP_CONTROL_HEADER_BYTES + REMOTE_DESKTOP_MAX_CONTROL_MESSAGE_BYTES + 16 * 1024;

const MAX_DEVICE_FIELD_CHARS: usize = 128;
const MAX_DISPLAY_NAME_LEN: usize = 256;
const MAX_DISPLAY_DIMENSION: u64 = 32_768;
const MAX_NOTICE_CODE_LEN: usize = 64;
const MAX_NOTICE_MESSAGE_LEN: usize = 1_024;

const VALID_MODES: &[&str] = &["control", "view"];
const VALID_QUALITIES: &[&str] = &["auto", "smooth", "crisp", "native"];
const VALID_CODECS: &[&str] = &["h264", "jpeg"];
const VALID_TRANSPORT_HINTS: &[&str] = &["direct", "p2p", "relay"];
const VALID_MOUSE_BUTTONS: &[&str] = &["left", "right", "middle"];
const VALID_MOUSE_ACTIONS: &[&str] = &["down", "up", "click", "doubleClick"];
const VALID_KEY_ACTIONS: &[&str] = &["down", "up", "press"];
const VALID_MODIFIERS: &[&str] = &["meta", "ctrl", "alt", "shift"];
const VALID_CURSOR_SHAPES: &[&str] = &[
    "arrow",
    "ibeam",
    "pointingHand",
    "crosshair",
    "resizeHorizontal",
    "resizeVertical",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum FrameType {
    Open = 0x01,
    Ack = 0x02,
    Data = 0x03,
    Credit = 0x04,
    End = 0x05,
    Cancel = 0x06,
    Error = 0x07,
}

impl FrameType {
    pub(super) fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Open),
            0x02 => Some(Self::Ack),
            0x03 => Some(Self::Data),
            0x04 => Some(Self::Credit),
            0x05 => Some(Self::End),
            0x06 => Some(Self::Cancel),
            0x07 => Some(Self::Error),
            _ => None,
        }
    }

    pub(super) const fn max_payload_bytes(self) -> usize {
        match self {
            Self::Data => MAX_BUS_FRAME_PAYLOAD_BYTES,
            Self::Credit => 4,
            Self::End => 0,
            Self::Open | Self::Ack | Self::Cancel | Self::Error => MAX_BUS_CONTROL_PAYLOAD_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BusFrame {
    pub(super) frame_type: FrameType,
    pub(super) stream_id: u32,
    pub(super) payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AckPayload {
    Ok { init_window: u32 },
    Err,
}

/// Scrubs sensitive bytes with volatile writes to resist dead-store elimination.
pub(super) fn zero_bytes(buf: &mut [u8]) {
    for byte in buf {
        // SAFETY: `byte` is a valid mutable reference to an initialized `u8`.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Constant-time equality comparison for equal-length authentication secrets.
pub(super) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && bool::from(left.ct_eq(right))
}

/// Generates a cryptographically secure 32-byte one-time session token.
pub(super) fn generate_session_token() -> Result<[u8; PLUGIN_STREAM_TOKEN_BYTES], &'static str> {
    let mut token = [0u8; PLUGIN_STREAM_TOKEN_BYTES];
    getrandom::fill(&mut token).map_err(|_| "token_rng_failed")?;
    Ok(token)
}

pub(super) fn is_valid_lane_window(value: u32) -> bool {
    value >= 1 && value <= MAX_STREAM_WINDOW_BYTES
}

pub(super) fn is_initiator_stream_id(stream_id: u32) -> bool {
    stream_id >= 1 && (stream_id & 1) == 1
}

/// Encodes a single PluginStreamBus v1 binary frame (12-byte BE header + payload).
pub(super) fn encode_bus_frame(
    frame_type: FrameType,
    stream_id: u32,
    payload: &[u8],
) -> Result<Vec<u8>, &'static str> {
    if frame_type != FrameType::Error && stream_id == 0 {
        return Err("invalid_stream_id");
    }
    if frame_type == FrameType::Credit && payload.len() != 4 {
        return Err("invalid_credit_payload");
    }
    if frame_type == FrameType::End && !payload.is_empty() {
        return Err("invalid_end_payload");
    }
    if payload.len() > frame_type.max_payload_bytes() {
        return Err("frame_too_large");
    }
    let payload_len = u32::try_from(payload.len()).map_err(|_| "frame_too_large")?;

    let mut out = Vec::with_capacity(PLUGIN_STREAM_FRAME_HEADER_BYTES + payload.len());
    out.push(PLUGIN_STREAM_FRAME_MAGIC_0);
    out.push(PLUGIN_STREAM_FRAME_MAGIC_1);
    out.push(PLUGIN_STREAM_BUS_PROTOCOL_VERSION);
    out.push(frame_type as u8);
    out.extend_from_slice(&stream_id.to_be_bytes());
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

pub(super) fn encode_credit_payload(add_bytes: u32) -> Result<[u8; 4], &'static str> {
    if !is_valid_lane_window(add_bytes) {
        return Err("invalid_credit");
    }
    Ok(add_bytes.to_be_bytes())
}

pub(super) fn decode_credit_payload(payload: &[u8]) -> Option<u32> {
    if payload.len() != 4 {
        return None;
    }
    let value = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
    is_valid_lane_window(value).then_some(value)
}

pub(super) fn encode_open_payload(
    channel: &str,
    init_window: u32,
    meta: &Value,
    peer_device_id: &str,
    peer_device_name: &str,
    via: &str,
) -> Result<Vec<u8>, &'static str> {
    if !is_valid_lane_window(init_window) {
        return Err("invalid_window");
    }
    let meta_bytes = serde_json::to_vec(meta).map_err(|_| "invalid_meta")?;
    if meta_bytes.len() > MAX_LANE_META_BYTES {
        return Err("meta_too_large");
    }
    let payload = json!({
        "channel": channel,
        "initWindow": init_window,
        "meta": meta,
        "peerDeviceId": peer_device_id,
        "peerDeviceName": peer_device_name,
        "via": via,
    });
    let bytes = serde_json::to_vec(&payload).map_err(|_| "encode_failed")?;
    if bytes.is_empty() || bytes.len() > MAX_BUS_CONTROL_PAYLOAD_BYTES {
        return Err("control_payload_too_large");
    }
    Ok(bytes)
}

pub(super) fn encode_ack_error_payload(code: &str, message: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "ok": false,
        "error": {
            "code": code,
            "message": message,
        }
    }))
    .unwrap_or_else(|_| br#"{"ok":false}"#.to_vec())
}

pub(super) fn encode_error_payload(code: &str, message: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "code": code,
        "message": message,
    }))
    .unwrap_or_default()
}

pub(super) fn decode_ack_payload(payload: &[u8]) -> Option<AckPayload> {
    if payload.is_empty() || payload.len() > MAX_BUS_CONTROL_PAYLOAD_BYTES {
        return None;
    }
    let raw: Value = serde_json::from_slice(payload).ok()?;
    let obj = raw.as_object()?;
    let ok = obj.get("ok")?.as_bool()?;
    if ok {
        let init_window = match obj.get("initWindow") {
            None => DEFAULT_STREAM_WINDOW_BYTES,
            Some(val) => {
                let n = val.as_u64()?;
                let n = u32::try_from(n).ok()?;
                if !is_valid_lane_window(n) {
                    return None;
                }
                n
            }
        };
        Some(AckPayload::Ok { init_window })
    } else {
        Some(AckPayload::Err)
    }
}

/// Incremental streaming decoder for PluginStreamBus v1 frames with strict bounds.
pub(super) struct BusFrameDecoder {
    buf: Vec<u8>,
    failed: bool,
}

impl BusFrameDecoder {
    pub(super) fn new() -> Self {
        Self {
            buf: Vec::new(),
            failed: false,
        }
    }

    pub(super) fn push(&mut self, chunk: &[u8]) -> Result<Vec<BusFrame>, &'static str> {
        if self.failed {
            return Err("bus_protocol_error");
        }
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        if self.buf.len().saturating_add(chunk.len()) > MAX_BUS_DECODER_BUFFER_BYTES {
            return self.fail("frame_too_large");
        }
        self.buf.extend_from_slice(chunk);

        let mut frames = Vec::new();
        let mut offset = 0usize;

        while self.buf.len().saturating_sub(offset) >= PLUGIN_STREAM_FRAME_HEADER_BYTES {
            let hdr = &self.buf[offset..offset + PLUGIN_STREAM_FRAME_HEADER_BYTES];
            if hdr[0] != PLUGIN_STREAM_FRAME_MAGIC_0 || hdr[1] != PLUGIN_STREAM_FRAME_MAGIC_1 {
                return self.fail("invalid_frame_magic");
            }
            if hdr[2] != PLUGIN_STREAM_BUS_PROTOCOL_VERSION {
                return self.fail("unsupported_bus_version");
            }
            let Some(frame_type) = FrameType::from_byte(hdr[3]) else {
                return self.fail("unknown_frame_type");
            };
            let stream_id = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
            let payload_len = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;

            if frame_type != FrameType::Error && stream_id == 0 {
                return self.fail("invalid_stream_id");
            }
            if payload_len > frame_type.max_payload_bytes() {
                return self.fail("frame_too_large");
            }
            if frame_type == FrameType::Credit && payload_len != 4 {
                return self.fail("invalid_credit_payload");
            }
            if frame_type == FrameType::End && payload_len != 0 {
                return self.fail("invalid_end_payload");
            }

            let total = PLUGIN_STREAM_FRAME_HEADER_BYTES + payload_len;
            if self.buf.len().saturating_sub(offset) < total {
                break;
            }
            let payload =
                self.buf[offset + PLUGIN_STREAM_FRAME_HEADER_BYTES..offset + total].to_vec();
            frames.push(BusFrame {
                frame_type,
                stream_id,
                payload,
            });
            offset += total;
        }

        if offset > 0 {
            if offset == self.buf.len() {
                self.buf.clear();
            } else {
                self.buf.drain(..offset);
            }
        }

        Ok(frames)
    }

    fn fail(&mut self, err: &'static str) -> Result<Vec<BusFrame>, &'static str> {
        self.failed = true;
        self.buf.clear();
        Err(err)
    }
}

/// Streaming decoder for 4-byte Big-Endian length-prefixed UTF-8 JSON on `rd/control`.
pub(super) struct RdControlDecoder {
    buf: Vec<u8>,
    failed: bool,
}

impl RdControlDecoder {
    pub(super) fn new() -> Self {
        Self {
            buf: Vec::new(),
            failed: false,
        }
    }

    pub(super) fn push(&mut self, chunk: &[u8]) -> Result<Vec<Value>, &'static str> {
        if self.failed {
            return Err("control_protocol_error");
        }
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        if self.buf.len().saturating_add(chunk.len()) > MAX_RD_CONTROL_DECODER_BUFFER_BYTES {
            return self.fail("control_message_too_large");
        }
        self.buf.extend_from_slice(chunk);

        let mut messages = Vec::new();
        let mut offset = 0usize;

        while self.buf.len().saturating_sub(offset) >= REMOTE_DESKTOP_CONTROL_HEADER_BYTES {
            let hdr = &self.buf[offset..offset + REMOTE_DESKTOP_CONTROL_HEADER_BYTES];
            let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            if len == 0 {
                return self.fail("empty_control_message");
            }
            if len > REMOTE_DESKTOP_MAX_CONTROL_MESSAGE_BYTES {
                return self.fail("control_message_too_large");
            }
            let total = REMOTE_DESKTOP_CONTROL_HEADER_BYTES + len;
            if self.buf.len().saturating_sub(offset) < total {
                break;
            }
            let slice = &self.buf[offset + REMOTE_DESKTOP_CONTROL_HEADER_BYTES..offset + total];
            let Ok(text) = std::str::from_utf8(slice) else {
                return self.fail("invalid_control_utf8");
            };
            let Ok(parsed) = serde_json::from_str::<Value>(text) else {
                return self.fail("invalid_control_json");
            };
            if !parsed.is_object() {
                return self.fail("invalid_control_json");
            }
            messages.push(parsed);
            offset += total;
        }

        if offset > 0 {
            if offset == self.buf.len() {
                self.buf.clear();
            } else {
                self.buf.drain(..offset);
            }
        }

        Ok(messages)
    }

    fn fail(&mut self, err: &'static str) -> Result<Vec<Value>, &'static str> {
        self.failed = true;
        self.buf.clear();
        Err(err)
    }
}

/// Encodes a validated `rd/control` JSON message with a 4-byte Big-Endian length prefix.
pub(super) fn encode_rd_control_message(value: &Value) -> Result<Vec<u8>, &'static str> {
    let body = serde_json::to_vec(value).map_err(|_| "invalid_control_message")?;
    if body.is_empty() || body.len() > REMOTE_DESKTOP_MAX_CONTROL_MESSAGE_BYTES {
        return Err("control_message_too_large");
    }
    let len = u32::try_from(body.len()).map_err(|_| "control_message_too_large")?;
    let mut out = Vec::with_capacity(REMOTE_DESKTOP_CONTROL_HEADER_BYTES + body.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Validates viewer identity parameters passed to `ViewerBus::open`.
pub(super) fn validate_open_identity(
    viewer: &str,
    device_id: &str,
    device_name: &str,
) -> Result<(), &'static str> {
    if viewer.is_empty()
        || viewer.len() > MAX_DEVICE_FIELD_CHARS
        || viewer.chars().any(char::is_control)
    {
        return Err("invalid_viewer_id");
    }
    if device_id.is_empty()
        || device_id.len() > MAX_DEVICE_FIELD_CHARS
        || device_id.chars().any(char::is_control)
    {
        return Err("invalid_device_id");
    }
    if device_name.chars().count() > MAX_DEVICE_FIELD_CHARS
        || device_name.chars().any(char::is_control)
    {
        return Err("invalid_device_name");
    }
    Ok(())
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_control_field");
        }
    }
    Ok(())
}

fn finite_f64(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn clamp_unit(v: f64) -> f64 {
    if v <= 0.0 {
        0.0
    } else if v >= 1.0 {
        1.0
    } else {
        v
    }
}

fn is_valid_key_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes[0].is_ascii_alphabetic() && bytes[1..].iter().all(u8::is_ascii_alphanumeric)
}

fn parse_modifiers(value: Option<&Value>) -> Result<Option<Vec<String>>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let arr = val.as_array().ok_or("invalid_input_modifiers")?;
    if arr.len() > VALID_MODIFIERS.len() {
        return Err("invalid_input_modifiers");
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let s = item.as_str().ok_or("invalid_input_modifiers")?;
        if !VALID_MODIFIERS.contains(&s) {
            return Err("invalid_input_modifiers");
        }
        if seen.insert(s) {
            out.push(s.to_owned());
        }
    }
    Ok(Some(out))
}

fn sanitize_input_event(value: &Value) -> Result<Value, &'static str> {
    let obj = value.as_object().ok_or("invalid_input_event")?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("invalid_input_event")?;
    match kind {
        "mouseMove" => {
            check_allowed_keys(obj, &["kind", "x", "y"])?;
            let x = finite_f64(obj.get("x")).ok_or("invalid_input_event")?;
            let y = finite_f64(obj.get("y")).ok_or("invalid_input_event")?;
            Ok(json!({
                "kind": "mouseMove",
                "x": clamp_unit(x),
                "y": clamp_unit(y),
            }))
        }
        "mouseMoveRel" => {
            check_allowed_keys(obj, &["kind", "dx", "dy"])?;
            let dx = finite_f64(obj.get("dx")).ok_or("invalid_input_event")?;
            let dy = finite_f64(obj.get("dy")).ok_or("invalid_input_event")?;
            if dx.abs() > 10_000.0 || dy.abs() > 10_000.0 {
                return Err("invalid_input_event");
            }
            Ok(json!({
                "kind": "mouseMoveRel",
                "dx": dx,
                "dy": dy,
            }))
        }
        "mouseButton" => {
            check_allowed_keys(obj, &["kind", "button", "action", "x", "y", "modifiers"])?;
            let button = obj
                .get("button")
                .and_then(Value::as_str)
                .filter(|b| VALID_MOUSE_BUTTONS.contains(b))
                .ok_or("invalid_input_event")?;
            let action = obj
                .get("action")
                .and_then(Value::as_str)
                .filter(|a| VALID_MOUSE_ACTIONS.contains(a))
                .ok_or("invalid_input_event")?;
            let has_x = obj.contains_key("x");
            let has_y = obj.contains_key("y");
            if has_x != has_y {
                return Err("invalid_input_event");
            }
            let coords = if has_x {
                let x = finite_f64(obj.get("x")).ok_or("invalid_input_event")?;
                let y = finite_f64(obj.get("y")).ok_or("invalid_input_event")?;
                Some((clamp_unit(x), clamp_unit(y)))
            } else {
                None
            };
            let modifiers = parse_modifiers(obj.get("modifiers"))?;
            let mut out = Map::new();
            out.insert("kind".into(), json!("mouseButton"));
            out.insert("button".into(), json!(button));
            out.insert("action".into(), json!(action));
            if let Some((x, y)) = coords {
                out.insert("x".into(), json!(x));
                out.insert("y".into(), json!(y));
            }
            if let Some(mods) = modifiers {
                out.insert("modifiers".into(), json!(mods));
            }
            Ok(Value::Object(out))
        }
        "wheel" => {
            check_allowed_keys(obj, &["kind", "deltaX", "deltaY", "x", "y"])?;
            let dx = finite_f64(obj.get("deltaX")).ok_or("invalid_input_event")?;
            let dy = finite_f64(obj.get("deltaY")).ok_or("invalid_input_event")?;
            if dx.abs() > 10_000.0 || dy.abs() > 10_000.0 {
                return Err("invalid_input_event");
            }
            let has_x = obj.contains_key("x");
            let has_y = obj.contains_key("y");
            if has_x != has_y {
                return Err("invalid_input_event");
            }
            let coords = if has_x {
                let x = finite_f64(obj.get("x")).ok_or("invalid_input_event")?;
                let y = finite_f64(obj.get("y")).ok_or("invalid_input_event")?;
                Some((clamp_unit(x), clamp_unit(y)))
            } else {
                None
            };
            let mut out = Map::new();
            out.insert("kind".into(), json!("wheel"));
            out.insert("deltaX".into(), json!(dx));
            out.insert("deltaY".into(), json!(dy));
            if let Some((x, y)) = coords {
                out.insert("x".into(), json!(x));
                out.insert("y".into(), json!(y));
            }
            Ok(Value::Object(out))
        }
        "key" => {
            check_allowed_keys(obj, &["kind", "code", "action", "modifiers"])?;
            let code = obj
                .get("code")
                .and_then(Value::as_str)
                .filter(|c| is_valid_key_code(c))
                .ok_or("invalid_input_event")?;
            let action = obj
                .get("action")
                .and_then(Value::as_str)
                .filter(|a| VALID_KEY_ACTIONS.contains(a))
                .ok_or("invalid_input_event")?;
            let modifiers = parse_modifiers(obj.get("modifiers"))?;
            let mut out = Map::new();
            out.insert("kind".into(), json!("key"));
            out.insert("code".into(), json!(code));
            out.insert("action".into(), json!(action));
            if let Some(mods) = modifiers {
                out.insert("modifiers".into(), json!(mods));
            }
            Ok(Value::Object(out))
        }
        "text" => {
            check_allowed_keys(obj, &["kind", "text"])?;
            let text = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_input_event")?;
            if text.is_empty() || text.len() > REMOTE_DESKTOP_MAX_TEXT_BYTES {
                return Err("invalid_input_event");
            }
            Ok(json!({
                "kind": "text",
                "text": text,
            }))
        }
        _ => Err("invalid_input_event"),
    }
}

/// Validates and canonicalizes an exact `RemoteDesktopHostToPluginControl` message
/// matching `src/shared/remote-desktop.ts`. Rejects unknown types and unexpected fields.
pub(super) fn validate_host_to_plugin_control(msg: &Value) -> Result<Value, &'static str> {
    let obj = msg.as_object().ok_or("invalid_control_message")?;
    let msg_type = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("invalid_control_message")?;

    match msg_type {
        "session.start" => {
            check_allowed_keys(
                obj,
                &[
                    "type",
                    "viewerId",
                    "mode",
                    "quality",
                    "codec",
                    "displayIndex",
                    "mapPrimaryModifier",
                    "localCursor",
                    "transportHint",
                ],
            )?;
            let viewer_id = obj
                .get("viewerId")
                .and_then(Value::as_str)
                .filter(|v| {
                    !v.is_empty()
                        && v.len() <= MAX_DEVICE_FIELD_CHARS
                        && !v.chars().any(char::is_control)
                })
                .ok_or("invalid_control_message")?;
            let mode = obj
                .get("mode")
                .and_then(Value::as_str)
                .filter(|m| VALID_MODES.contains(m))
                .ok_or("invalid_control_message")?;
            let quality = obj
                .get("quality")
                .and_then(Value::as_str)
                .filter(|q| VALID_QUALITIES.contains(q))
                .ok_or("invalid_control_message")?;
            let codec = obj
                .get("codec")
                .and_then(Value::as_str)
                .filter(|c| VALID_CODECS.contains(c))
                .ok_or("invalid_control_message")?;
            let display_index = obj
                .get("displayIndex")
                .and_then(Value::as_u64)
                .filter(|&i| i <= REMOTE_DESKTOP_MAX_DISPLAY_INDEX)
                .ok_or("invalid_control_message")?;
            let map_primary = obj
                .get("mapPrimaryModifier")
                .and_then(Value::as_bool)
                .ok_or("invalid_control_message")?;

            let mut out = Map::new();
            out.insert("type".into(), json!("session.start"));
            out.insert("viewerId".into(), json!(viewer_id));
            out.insert("mode".into(), json!(mode));
            out.insert("quality".into(), json!(quality));
            out.insert("codec".into(), json!(codec));
            out.insert("displayIndex".into(), json!(display_index));
            out.insert("mapPrimaryModifier".into(), json!(map_primary));

            if let Some(raw_cursor) = obj.get("localCursor") {
                let local_cursor = raw_cursor.as_bool().ok_or("invalid_control_message")?;
                out.insert("localCursor".into(), json!(local_cursor));
            }
            if let Some(raw_hint) = obj.get("transportHint") {
                let hint = raw_hint
                    .as_str()
                    .filter(|h| VALID_TRANSPORT_HINTS.contains(h))
                    .ok_or("invalid_control_message")?;
                out.insert("transportHint".into(), json!(hint));
            }
            Ok(Value::Object(out))
        }
        "session.setMode" => {
            check_allowed_keys(obj, &["type", "mode"])?;
            let mode = obj
                .get("mode")
                .and_then(Value::as_str)
                .filter(|m| VALID_MODES.contains(m))
                .ok_or("invalid_control_message")?;
            Ok(json!({ "type": "session.setMode", "mode": mode }))
        }
        "session.setQuality" => {
            check_allowed_keys(obj, &["type", "quality"])?;
            let quality = obj
                .get("quality")
                .and_then(Value::as_str)
                .filter(|q| VALID_QUALITIES.contains(q))
                .ok_or("invalid_control_message")?;
            Ok(json!({ "type": "session.setQuality", "quality": quality }))
        }
        "session.selectDisplay" => {
            check_allowed_keys(obj, &["type", "displayIndex"])?;
            let display_index = obj
                .get("displayIndex")
                .and_then(Value::as_u64)
                .filter(|&i| i <= REMOTE_DESKTOP_MAX_DISPLAY_INDEX)
                .ok_or("invalid_control_message")?;
            Ok(json!({ "type": "session.selectDisplay", "displayIndex": display_index }))
        }
        "session.setModifierMap" => {
            check_allowed_keys(obj, &["type", "mapPrimaryModifier"])?;
            let map_primary = obj
                .get("mapPrimaryModifier")
                .and_then(Value::as_bool)
                .ok_or("invalid_control_message")?;
            Ok(json!({ "type": "session.setModifierMap", "mapPrimaryModifier": map_primary }))
        }
        "session.setLocalCursor" => {
            check_allowed_keys(obj, &["type", "localCursor"])?;
            let local_cursor = obj
                .get("localCursor")
                .and_then(Value::as_bool)
                .ok_or("invalid_control_message")?;
            Ok(json!({ "type": "session.setLocalCursor", "localCursor": local_cursor }))
        }
        "video.pause" => {
            check_allowed_keys(obj, &["type", "paused"])?;
            let paused = obj
                .get("paused")
                .and_then(Value::as_bool)
                .ok_or("invalid_control_message")?;
            Ok(json!({ "type": "video.pause", "paused": paused }))
        }
        "video.requestKeyframe" => {
            check_allowed_keys(obj, &["type"])?;
            Ok(json!({ "type": "video.requestKeyframe" }))
        }
        "video.ack" => {
            check_allowed_keys(obj, &["type", "seq", "recvAtUs", "bytes", "decodeMs"])?;
            let seq = obj
                .get("seq")
                .and_then(Value::as_u64)
                .filter(|&s| s <= u32::MAX as u64)
                .ok_or("invalid_control_message")?;
            let mut out = Map::new();
            out.insert("type".into(), json!("video.ack"));
            out.insert("seq".into(), json!(seq));
            if let Some(raw) = obj.get("recvAtUs") {
                if let Some(u) = raw.as_u64().filter(|&v| v <= MAX_SAFE_INTEGER) {
                    out.insert("recvAtUs".into(), json!(u));
                } else {
                    let n = finite_f64(Some(raw))
                        .filter(|&v| v >= 0.0)
                        .ok_or("invalid_control_message")?;
                    out.insert("recvAtUs".into(), json!(n));
                }
            }
            if let Some(raw) = obj.get("bytes") {
                let n = raw
                    .as_u64()
                    .filter(|&v| v <= MAX_SAFE_INTEGER)
                    .ok_or("invalid_control_message")?;
                out.insert("bytes".into(), json!(n));
            }
            if let Some(raw) = obj.get("decodeMs") {
                if let Some(u) = raw.as_u64().filter(|&v| v <= MAX_SAFE_INTEGER) {
                    out.insert("decodeMs".into(), json!(u));
                } else {
                    let n = finite_f64(Some(raw))
                        .filter(|&v| v >= 0.0)
                        .ok_or("invalid_control_message")?;
                    out.insert("decodeMs".into(), json!(n));
                }
            }
            Ok(Value::Object(out))
        }
        "input" => {
            check_allowed_keys(obj, &["type", "event"])?;
            let raw_event = obj.get("event").ok_or("invalid_control_message")?;
            let event = sanitize_input_event(raw_event)?;
            Ok(json!({ "type": "input", "event": event }))
        }
        "input.releaseAll" => {
            check_allowed_keys(obj, &["type"])?;
            Ok(json!({ "type": "input.releaseAll" }))
        }
        _ => Err("unsupported_control_type"),
    }
}

/// Validates and normalizes a single `RemoteDesktopDisplay` object matching
/// `isRemoteDesktopDisplay` in `src/shared/remote-desktop.ts`.
pub(super) fn parse_display(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_u64()?;
    if id > MAX_SAFE_INTEGER {
        return None;
    }
    let index = obj.get("index")?.as_u64()?;
    if index > REMOTE_DESKTOP_MAX_DISPLAY_INDEX {
        return None;
    }
    let name = obj.get("name")?.as_str()?;
    if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_LEN {
        return None;
    }
    let width = obj.get("width")?.as_u64()?;
    let height = obj.get("height")?.as_u64()?;
    if width == 0 || width > MAX_DISPLAY_DIMENSION || height == 0 || height > MAX_DISPLAY_DIMENSION
    {
        return None;
    }
    let scale_factor = finite_f64(obj.get("scaleFactor"))?;
    if scale_factor <= 0.0 || scale_factor > 16.0 {
        return None;
    }
    let primary = obj.get("primary")?.as_bool()?;
    Some(json!({
        "id": id,
        "index": index,
        "name": name,
        "width": width,
        "height": height,
        "scaleFactor": scale_factor,
        "primary": primary,
    }))
}

/// Parses an array of `RemoteDesktopDisplay` objects, filtering out malformed items
/// just like `parseDisplays` in `src/host-services/remote-desktop/plugin-bridge.ts`.
pub(super) fn parse_displays(raw: &Value) -> Option<Vec<Value>> {
    let arr = raw.as_array()?;
    let mut out = Vec::with_capacity(arr.len().min(16));
    for item in arr
        .iter()
        .take((REMOTE_DESKTOP_MAX_DISPLAY_INDEX as usize) + 1)
    {
        if let Some(display) = parse_display(item) {
            out.push(display);
        }
    }
    Some(out)
}

/// Validates a `RemoteDesktopPluginToHostControl` message decoded from `rd/control`.
pub(super) fn validate_plugin_to_host_control(msg: &Value) -> bool {
    let Some(obj) = msg.as_object() else {
        return false;
    };
    let Some(msg_type) = obj.get("type").and_then(Value::as_str) else {
        return false;
    };
    match msg_type {
        "session.ready" => {
            let viewer_ok = obj
                .get("viewerId")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty() && v.len() <= MAX_DEVICE_FIELD_CHARS);
            let displays_ok = obj.get("displays").and_then(parse_displays).is_some();
            let active_ok = obj
                .get("activeDisplayIndex")
                .and_then(Value::as_u64)
                .is_some_and(|i| i <= REMOTE_DESKTOP_MAX_DISPLAY_INDEX);
            let codec_ok = obj
                .get("codec")
                .and_then(Value::as_str)
                .is_some_and(|c| VALID_CODECS.contains(&c));
            let hw_ok = obj.get("hardware").and_then(Value::as_bool).is_some();
            let w_ok = obj
                .get("width")
                .and_then(Value::as_u64)
                .is_some_and(|w| w <= MAX_DISPLAY_DIMENSION);
            let h_ok = obj
                .get("height")
                .and_then(Value::as_u64)
                .is_some_and(|h| h <= MAX_DISPLAY_DIMENSION);
            viewer_ok && displays_ok && active_ok && codec_ok && hw_ok && w_ok && h_ok
        }
        "displays.changed" => {
            let displays_ok = obj.get("displays").and_then(parse_displays).is_some();
            let active_ok = obj
                .get("activeDisplayIndex")
                .and_then(Value::as_u64)
                .is_some_and(|i| i <= REMOTE_DESKTOP_MAX_DISPLAY_INDEX);
            displays_ok && active_ok
        }
        "cursor.state" => {
            let x_ok = finite_f64(obj.get("x")).is_some();
            let y_ok = finite_f64(obj.get("y")).is_some();
            let vis_ok = obj.get("visible").and_then(Value::as_bool).is_some();
            let shape_ok = obj
                .get("shape")
                .and_then(Value::as_str)
                .is_some_and(|s| VALID_CURSOR_SHAPES.contains(&s));
            x_ok && y_ok && vis_ok && shape_ok
        }
        "notice" => {
            let code_ok = obj.get("code").and_then(Value::as_str).is_some_and(|c| {
                !c.is_empty()
                    && c.len() <= MAX_NOTICE_CODE_LEN
                    && c.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
            let msg_ok = obj
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.len() <= MAX_NOTICE_MESSAGE_LEN);
            code_ok && msg_ok
        }
        "session.stats" => true,
        _ => false,
    }
}
