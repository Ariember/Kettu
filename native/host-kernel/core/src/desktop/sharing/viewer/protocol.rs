//! Wire framing, strict input/meta validation, and plugin event sanitization for
//! Remote Desktop direct Data Lane viewer sessions (`sh.kettu.remote-desktop`).

use serde_json::{Map, Number, Value, json};

pub(super) const CONTROL_HEADER_BYTES: usize = 4;
pub(super) const MAX_CONTROL_MESSAGE_BYTES: usize = 65_536;
pub(super) const MAX_CONTROL_BUFFER_BYTES: usize =
    4 * (CONTROL_HEADER_BYTES + MAX_CONTROL_MESSAGE_BYTES);

pub(super) const MAX_DISPLAY_INDEX: u8 = 15;
pub(super) const MAX_DISPLAYS: usize = 16;
pub(super) const MAX_DISPLAY_DIMENSION: u64 = 32_768;
pub(super) const MAX_DISPLAY_SCALE: f64 = 16.0;

pub(super) const MAX_VIEWER_ID_LEN: usize = 64;
pub(super) const MAX_DEVICE_ID_LEN: usize = 128;
pub(super) const MAX_LABEL_CHARS: usize = 80;
pub(super) const MAX_TEXT_BYTES: usize = 4_096;
pub(super) const MAX_POINTER_DELTA: f64 = 10_000.0;
pub(super) const MAX_DECODE_MS: f64 = 60_000.0;
pub(super) const MAX_STATS_MS: f64 = 600_000.0;
pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

const OPEN_META_KEYS: &[&str] = &[
    "viewerId",
    "mode",
    "takeOver",
    "quality",
    "codec",
    "displayIndex",
    "mapPrimaryModifier",
    "localCursor",
    "clipboard",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    View,
    Control,
}

impl Mode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Control => "control",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "view" => Some(Self::View),
            "control" => Some(Self::Control),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Quality {
    Auto,
    Smooth,
    Crisp,
    Native,
}

impl Quality {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Smooth => "smooth",
            Self::Crisp => "crisp",
            Self::Native => "native",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "auto" => Some(Self::Auto),
            "smooth" => Some(Self::Smooth),
            "crisp" => Some(Self::Crisp),
            "native" => Some(Self::Native),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Codec {
    H264,
    Jpeg,
}

impl Codec {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Jpeg => "jpeg",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "h264" => Some(Self::H264),
            "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "middle" => Some(Self::Middle),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MouseAction {
    Down,
    Up,
    Click,
    DoubleClick,
}

impl MouseAction {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::Click => "click",
            Self::DoubleClick => "doubleClick",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "down" => Some(Self::Down),
            "up" => Some(Self::Up),
            "click" => Some(Self::Click),
            "doubleClick" => Some(Self::DoubleClick),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyAction {
    Down,
    Up,
    Press,
}

impl KeyAction {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::Press => "press",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "down" => Some(Self::Down),
            "up" => Some(Self::Up),
            "press" => Some(Self::Press),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Modifier {
    Meta,
    Ctrl,
    Alt,
    Shift,
}

impl Modifier {
    fn as_str(self) -> &'static str {
        match self {
            Self::Meta => "meta",
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Shift => "shift",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "meta" => Some(Self::Meta),
            "ctrl" => Some(Self::Ctrl),
            "alt" => Some(Self::Alt),
            "shift" => Some(Self::Shift),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DisplayInfo {
    pub(super) id: u64,
    pub(super) index: u8,
    pub(super) name: String,
    pub(super) width: u64,
    pub(super) height: u64,
    pub(super) scale_factor: f64,
    pub(super) primary: bool,
}

impl DisplayInfo {
    pub(super) fn fallback_primary() -> Self {
        Self {
            id: 0,
            index: 0,
            name: "Primary Display".to_owned(),
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            primary: true,
        }
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "index": self.index,
            "name": self.name,
            "width": self.width,
            "height": self.height,
            "scaleFactor": self.scale_factor,
            "primary": self.primary,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OpenMeta {
    pub(super) viewer_id: String,
    pub(super) requested_mode: Mode,
    pub(super) quality: Quality,
    pub(super) codec: Codec,
    pub(super) display_index: u8,
    pub(super) map_primary_modifier: bool,
    pub(super) local_cursor: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum InputEvent {
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseMoveRel {
        dx: f64,
        dy: f64,
    },
    MouseButton {
        button: MouseButton,
        action: MouseAction,
        coords: Option<(f64, f64)>,
        modifiers: Option<Vec<Modifier>>,
    },
    Wheel {
        delta_x: f64,
        delta_y: f64,
        coords: Option<(f64, f64)>,
    },
    Key {
        code: String,
        action: KeyAction,
        modifiers: Option<Vec<Modifier>>,
    },
    Text {
        text: String,
    },
}

impl InputEvent {
    pub(super) fn to_json(&self) -> Value {
        match self {
            Self::MouseMove { x, y } => json!({
                "kind": "mouseMove",
                "x": x,
                "y": y,
            }),
            Self::MouseMoveRel { dx, dy } => json!({
                "kind": "mouseMoveRel",
                "dx": dx,
                "dy": dy,
            }),
            Self::MouseButton {
                button,
                action,
                coords,
                modifiers,
            } => {
                let mut map = Map::new();
                map.insert("kind".to_owned(), Value::String("mouseButton".to_owned()));
                map.insert(
                    "button".to_owned(),
                    Value::String(button.as_str().to_owned()),
                );
                map.insert(
                    "action".to_owned(),
                    Value::String(action.as_str().to_owned()),
                );
                if let Some((x, y)) = coords {
                    map.insert("x".to_owned(), json!(x));
                    map.insert("y".to_owned(), json!(y));
                }
                if let Some(mods) = modifiers {
                    map.insert(
                        "modifiers".to_owned(),
                        Value::Array(
                            mods.iter()
                                .map(|m| Value::String(m.as_str().to_owned()))
                                .collect(),
                        ),
                    );
                }
                Value::Object(map)
            }
            Self::Wheel {
                delta_x,
                delta_y,
                coords,
            } => {
                let mut map = Map::new();
                map.insert("kind".to_owned(), Value::String("wheel".to_owned()));
                map.insert("deltaX".to_owned(), json!(delta_x));
                map.insert("deltaY".to_owned(), json!(delta_y));
                if let Some((x, y)) = coords {
                    map.insert("x".to_owned(), json!(x));
                    map.insert("y".to_owned(), json!(y));
                }
                Value::Object(map)
            }
            Self::Key {
                code,
                action,
                modifiers,
            } => {
                let mut map = Map::new();
                map.insert("kind".to_owned(), Value::String("key".to_owned()));
                map.insert("code".to_owned(), Value::String(code.clone()));
                map.insert(
                    "action".to_owned(),
                    Value::String(action.as_str().to_owned()),
                );
                if let Some(mods) = modifiers {
                    map.insert(
                        "modifiers".to_owned(),
                        Value::Array(
                            mods.iter()
                                .map(|m| Value::String(m.as_str().to_owned()))
                                .collect(),
                        ),
                    );
                }
                Value::Object(map)
            }
            Self::Text { text } => json!({
                "kind": "text",
                "text": text,
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct VideoAck {
    pub(super) seq: u32,
    pub(super) recv_at_us: Option<Number>,
    pub(super) bytes: Option<u64>,
    pub(super) decode_ms: Option<f64>,
}

impl VideoAck {
    pub(super) fn to_plugin_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("type".to_owned(), Value::String("video.ack".to_owned()));
        map.insert("seq".to_owned(), json!(self.seq));
        if let Some(recv) = &self.recv_at_us {
            map.insert("recvAtUs".to_owned(), Value::Number(recv.clone()));
        }
        if let Some(bytes) = self.bytes {
            map.insert("bytes".to_owned(), json!(bytes));
        }
        if let Some(decode_ms) = self.decode_ms {
            map.insert("decodeMs".to_owned(), json!(decode_ms));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ViewerControl {
    Input(InputEvent),
    InputReleaseAll,
    VideoAck(VideoAck),
    VideoPause { paused: bool },
    VideoRequestKeyframe,
    SetQuality(Quality),
    SelectDisplay { display_index: u8 },
    SetMode(Mode),
    SetLocalCursor { local_cursor: bool },
    TakeOver,
    Ping { id: i64, sent_at_ms: Number },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PluginControl {
    SessionReady {
        viewer_id: Option<String>,
        displays: Vec<DisplayInfo>,
        active_display_index: Option<u8>,
        codec: Option<Codec>,
        hardware: Option<bool>,
        width: Option<u64>,
        height: Option<u64>,
    },
    DisplaysChanged {
        displays: Vec<DisplayInfo>,
        active_display_index: u8,
    },
    CursorState {
        x: f64,
        y: f64,
        visible: bool,
        shape: &'static str,
    },
    Notice {
        code: &'static str,
        message: &'static str,
    },
    SessionStats(Value),
}

/// Streaming decoder for 4-byte Big-Endian length-prefixed UTF-8 JSON `rd/control` frames.
#[derive(Default)]
pub(super) struct ControlDecoder {
    pending: Vec<u8>,
    failed: bool,
}

impl ControlDecoder {
    pub(super) fn push(&mut self, chunk: &[u8]) -> Result<Vec<Value>, &'static str> {
        if self.failed {
            return Err("invalid_frame");
        }
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        if self.pending.len().saturating_add(chunk.len()) > MAX_CONTROL_BUFFER_BYTES {
            self.failed = true;
            self.pending.clear();
            return Err("frame_too_large");
        }
        self.pending.extend_from_slice(chunk);

        let mut messages = Vec::new();
        let mut offset = 0usize;
        while self.pending.len() - offset >= CONTROL_HEADER_BYTES {
            let len = u32::from_be_bytes([
                self.pending[offset],
                self.pending[offset + 1],
                self.pending[offset + 2],
                self.pending[offset + 3],
            ]) as usize;
            if len == 0 {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            }
            if len > MAX_CONTROL_MESSAGE_BYTES {
                self.failed = true;
                self.pending.clear();
                return Err("frame_too_large");
            }
            let total = CONTROL_HEADER_BYTES + len;
            if self.pending.len() - offset < total {
                break;
            }
            let body = &self.pending[offset + CONTROL_HEADER_BYTES..offset + total];
            let Ok(text) = std::str::from_utf8(body) else {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            };
            let Ok(val) = serde_json::from_str::<Value>(text) else {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            };
            if !val.is_object() {
                self.failed = true;
                self.pending.clear();
                return Err("invalid_frame");
            }
            messages.push(val);
            offset += total;
        }
        if offset > 0 {
            self.pending.drain(..offset);
        }
        Ok(messages)
    }
}

/// Encodes a host->viewer `rd/control` message with 4-byte BE length prefix (max 64 KiB).
pub(super) fn encode_control(msg: &Value) -> Result<Vec<u8>, &'static str> {
    let mut out = vec![0u8; CONTROL_HEADER_BYTES];
    serde_json::to_writer(&mut out, msg).map_err(|_| "invalid_frame")?;
    let body_len = out.len().saturating_sub(CONTROL_HEADER_BYTES);
    if body_len == 0 {
        return Err("invalid_frame");
    }
    if body_len > MAX_CONTROL_MESSAGE_BYTES {
        return Err("frame_too_large");
    }
    out[..CONTROL_HEADER_BYTES].copy_from_slice(&(body_len as u32).to_be_bytes());
    Ok(out)
}

/// Validates a caller device ID (non-empty, bounded, no control characters).
pub(super) fn validate_device_id(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_DEVICE_ID_LEN
        || raw.chars().any(char::is_control)
    {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

/// Sanitizes an untrusted label for wire display: strips controls, collapses whitespace, caps length.
pub(super) fn sanitize_label(raw: &str, max_chars: usize) -> Option<String> {
    let mut normalized = String::new();
    let mut prev_space = true;
    for ch in raw.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if mapped.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(max_chars).collect())
}

pub(super) fn sanitize_device_name(raw: &str) -> String {
    sanitize_label(raw, MAX_LABEL_CHARS).unwrap_or_else(|| "Remote device".to_owned())
}

/// Validates a `rd/control` open metadata object strictly against `RemoteDesktopOpenParams`.
pub(super) fn parse_open_meta(meta: &Value) -> Result<OpenMeta, &'static str> {
    let obj = meta.as_object().ok_or("invalid_request")?;
    for key in obj.keys() {
        if !OPEN_META_KEYS.contains(&key.as_str()) {
            return Err("invalid_request");
        }
    }

    let raw_id = obj
        .get("viewerId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let viewer_id = validate_viewer_id(raw_id)?;

    let requested_mode = match obj.get("mode") {
        None => Mode::Control,
        Some(v) => v.as_str().and_then(Mode::parse).ok_or("invalid_request")?,
    };

    if let Some(v) = obj.get("takeOver")
        && !v.is_boolean()
    {
        return Err("invalid_request");
    }

    let quality = match obj.get("quality") {
        None => Quality::Auto,
        Some(v) => v
            .as_str()
            .and_then(Quality::parse)
            .ok_or("invalid_request")?,
    };

    let codec = match obj.get("codec") {
        None => Codec::H264,
        Some(v) => v.as_str().and_then(Codec::parse).ok_or("invalid_request")?,
    };

    let display_index = match obj.get("displayIndex") {
        None => 0,
        Some(v) => parse_display_index(v).ok_or("invalid_request")?,
    };

    let map_primary_modifier = match obj.get("mapPrimaryModifier") {
        None => true,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };

    let local_cursor = match obj.get("localCursor") {
        None => true,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };

    // Clipboard is accepted in open meta for client compatibility but always disabled on host.
    if let Some(v) = obj.get("clipboard")
        && !v.is_boolean()
    {
        return Err("invalid_request");
    }

    Ok(OpenMeta {
        viewer_id,
        requested_mode,
        quality,
        codec,
        display_index,
        map_primary_modifier,
        local_cursor,
    })
}

fn validate_viewer_id(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_VIEWER_ID_LEN || trimmed.contains("..") {
        return Err("invalid_request");
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> bool {
    obj.keys().all(|k| allowed.contains(&k.as_str()))
}

fn normalize_zero(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n }
}

fn parse_unit_coord(v: &Value) -> Option<f64> {
    let n = v.as_f64()?;
    if n.is_finite() && (0.0..=1.0).contains(&n) {
        Some(normalize_zero(n))
    } else {
        None
    }
}

fn parse_optional_coords(obj: &Map<String, Value>) -> Option<Option<(f64, f64)>> {
    match (obj.get("x"), obj.get("y")) {
        (None, None) => Some(None),
        (Some(x), Some(y)) => Some(Some((parse_unit_coord(x)?, parse_unit_coord(y)?))),
        _ => None,
    }
}

fn parse_pointer_delta(v: &Value) -> Option<f64> {
    let n = v.as_f64()?;
    if n.is_finite() && n.abs() <= MAX_POINTER_DELTA {
        Some(normalize_zero(n))
    } else {
        None
    }
}

fn parse_display_index(v: &Value) -> Option<u8> {
    v.as_u64()
        .filter(|&n| n <= MAX_DISPLAY_INDEX as u64)
        .map(|n| n as u8)
}

fn parse_modifiers(v: Option<&Value>) -> Option<Option<Vec<Modifier>>> {
    let Some(val) = v else {
        return Some(None);
    };
    let arr = val.as_array()?;
    if arr.len() > 4 {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let m = Modifier::parse(item.as_str()?)?;
        if !out.contains(&m) {
            out.push(m);
        }
    }
    Some(Some(out))
}

fn is_valid_key_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_alphabetic()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric())
}

fn parse_input_event(val: &Value) -> Option<InputEvent> {
    let obj = val.as_object()?;
    let kind = obj.get("kind")?.as_str()?;
    match kind {
        "mouseMove" => {
            if !check_allowed_keys(obj, &["kind", "x", "y"]) {
                return None;
            }
            let x = parse_unit_coord(obj.get("x")?)?;
            let y = parse_unit_coord(obj.get("y")?)?;
            Some(InputEvent::MouseMove { x, y })
        }
        "mouseMoveRel" => {
            if !check_allowed_keys(obj, &["kind", "dx", "dy"]) {
                return None;
            }
            let dx = parse_pointer_delta(obj.get("dx")?)?;
            let dy = parse_pointer_delta(obj.get("dy")?)?;
            Some(InputEvent::MouseMoveRel { dx, dy })
        }
        "mouseButton" => {
            if !check_allowed_keys(obj, &["kind", "button", "action", "x", "y", "modifiers"]) {
                return None;
            }
            let button = MouseButton::parse(obj.get("button")?.as_str()?)?;
            let action = MouseAction::parse(obj.get("action")?.as_str()?)?;
            let coords = parse_optional_coords(obj)?;
            let modifiers = parse_modifiers(obj.get("modifiers"))?;
            Some(InputEvent::MouseButton {
                button,
                action,
                coords,
                modifiers,
            })
        }
        "wheel" => {
            if !check_allowed_keys(obj, &["kind", "deltaX", "deltaY", "x", "y"]) {
                return None;
            }
            let delta_x = parse_pointer_delta(obj.get("deltaX")?)?;
            let delta_y = parse_pointer_delta(obj.get("deltaY")?)?;
            let coords = parse_optional_coords(obj)?;
            Some(InputEvent::Wheel {
                delta_x,
                delta_y,
                coords,
            })
        }
        "key" => {
            if !check_allowed_keys(obj, &["kind", "code", "action", "modifiers"]) {
                return None;
            }
            let code = obj.get("code")?.as_str()?;
            if !is_valid_key_code(code) {
                return None;
            }
            let action = KeyAction::parse(obj.get("action")?.as_str()?)?;
            let modifiers = parse_modifiers(obj.get("modifiers"))?;
            Some(InputEvent::Key {
                code: code.to_owned(),
                action,
                modifiers,
            })
        }
        "text" => {
            if !check_allowed_keys(obj, &["kind", "text"]) {
                return None;
            }
            let text = obj.get("text")?.as_str()?;
            if text.is_empty() || text.len() > MAX_TEXT_BYTES || text.contains('\0') {
                return None;
            }
            Some(InputEvent::Text {
                text: text.to_owned(),
            })
        }
        _ => None,
    }
}

fn parse_non_negative_number(v: &Value) -> Option<Number> {
    if let Some(u) = v.as_u64() {
        return (u <= MAX_SAFE_INTEGER).then(|| Number::from(u));
    }
    let f = v.as_f64()?;
    if !f.is_finite() || f < 0.0 || f > MAX_SAFE_INTEGER as f64 {
        return None;
    }
    let normalized = normalize_zero(f);
    if normalized.fract() == 0.0 {
        return Some(Number::from(normalized as u64));
    }
    Number::from_f64(normalized)
}

/// Strictly validates a viewer->host `rd/control` message.
/// Returns `None` for disallowed, malformed, unknown, agent, or clipboard messages.
pub(super) fn parse_viewer_control(val: &Value) -> Option<ViewerControl> {
    let obj = val.as_object()?;
    let msg_type = obj.get("type")?.as_str()?;
    match msg_type {
        "input" => {
            if !check_allowed_keys(obj, &["type", "event"]) {
                return None;
            }
            Some(ViewerControl::Input(parse_input_event(obj.get("event")?)?))
        }
        "input.releaseAll" => {
            if !check_allowed_keys(obj, &["type"]) {
                return None;
            }
            Some(ViewerControl::InputReleaseAll)
        }
        "video.ack" => {
            if !check_allowed_keys(obj, &["type", "seq", "recvAtUs", "bytes", "decodeMs"]) {
                return None;
            }
            let seq = obj.get("seq")?.as_u64().filter(|&n| n <= u32::MAX as u64)? as u32;
            let recv_at_us = match obj.get("recvAtUs") {
                None => None,
                Some(v) => Some(parse_non_negative_number(v)?),
            };
            let bytes = match obj.get("bytes") {
                None => None,
                Some(v) => Some(v.as_u64().filter(|&n| n <= MAX_SAFE_INTEGER)?),
            };
            let decode_ms = match obj.get("decodeMs") {
                None => None,
                Some(v) => {
                    let n = v.as_f64()?;
                    if n.is_finite() && (0.0..=MAX_DECODE_MS).contains(&n) {
                        Some(normalize_zero(n))
                    } else {
                        None
                    }
                }
            };
            Some(ViewerControl::VideoAck(VideoAck {
                seq,
                recv_at_us,
                bytes,
                decode_ms,
            }))
        }
        "video.pause" => {
            if !check_allowed_keys(obj, &["type", "paused"]) {
                return None;
            }
            Some(ViewerControl::VideoPause {
                paused: obj.get("paused")?.as_bool()?,
            })
        }
        "video.requestKeyframe" => {
            if !check_allowed_keys(obj, &["type"]) {
                return None;
            }
            Some(ViewerControl::VideoRequestKeyframe)
        }
        "session.setQuality" => {
            if !check_allowed_keys(obj, &["type", "quality"]) {
                return None;
            }
            Some(ViewerControl::SetQuality(Quality::parse(
                obj.get("quality")?.as_str()?,
            )?))
        }
        "session.selectDisplay" => {
            if !check_allowed_keys(obj, &["type", "displayIndex"]) {
                return None;
            }
            Some(ViewerControl::SelectDisplay {
                display_index: parse_display_index(obj.get("displayIndex")?)?,
            })
        }
        "session.setMode" => {
            if !check_allowed_keys(obj, &["type", "mode"]) {
                return None;
            }
            Some(ViewerControl::SetMode(Mode::parse(
                obj.get("mode")?.as_str()?,
            )?))
        }
        "session.setLocalCursor" => {
            if !check_allowed_keys(obj, &["type", "localCursor"]) {
                return None;
            }
            Some(ViewerControl::SetLocalCursor {
                local_cursor: obj.get("localCursor")?.as_bool()?,
            })
        }
        "session.takeOver" => {
            if !check_allowed_keys(obj, &["type"]) {
                return None;
            }
            Some(ViewerControl::TakeOver)
        }
        "session.ping" => {
            if !check_allowed_keys(obj, &["type", "id", "sentAtMs"]) {
                return None;
            }
            let id = obj
                .get("id")?
                .as_i64()
                .filter(|&n| n.unsigned_abs() <= MAX_SAFE_INTEGER)?;
            let sent_at_ms = parse_non_negative_number(obj.get("sentAtMs")?)?;
            Some(ViewerControl::Ping { id, sent_at_ms })
        }
        // Clipboard, agent automation, and unknown ops are strictly rejected.
        _ => None,
    }
}

/// Sanitizes an array of display descriptors from the helper or `ViewerBus::displays()`.
pub(super) fn sanitize_displays(raw: &[Value]) -> Vec<DisplayInfo> {
    let mut out = Vec::new();
    let mut seen_indices = [false; MAX_DISPLAYS];
    for entry in raw {
        if out.len() >= MAX_DISPLAYS {
            break;
        }
        let Some(display) = sanitize_display(entry) else {
            continue;
        };
        let slot = display.index as usize;
        if seen_indices[slot] {
            continue;
        }
        seen_indices[slot] = true;
        out.push(display);
    }
    out
}

fn sanitize_display(raw: &Value) -> Option<DisplayInfo> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_u64().filter(|&n| n <= MAX_SAFE_INTEGER)?;
    let index = parse_display_index(obj.get("index")?)?;
    let width = obj
        .get("width")?
        .as_u64()
        .filter(|&n| (1..=MAX_DISPLAY_DIMENSION).contains(&n))?;
    let height = obj
        .get("height")?
        .as_u64()
        .filter(|&n| (1..=MAX_DISPLAY_DIMENSION).contains(&n))?;
    let scale_factor = obj
        .get("scaleFactor")?
        .as_f64()
        .filter(|&n| n.is_finite() && n > 0.0 && n <= MAX_DISPLAY_SCALE)?;
    let primary = obj.get("primary")?.as_bool()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_label(s, MAX_LABEL_CHARS))
        .unwrap_or_else(|| format!("Display {}", index + 1));

    Some(DisplayInfo {
        id,
        index,
        name,
        width,
        height,
        scale_factor,
        primary,
    })
}

fn sanitize_cursor_shape(raw: Option<&str>) -> &'static str {
    match raw {
        Some("ibeam") => "ibeam",
        Some("pointingHand") => "pointingHand",
        Some("crosshair") => "crosshair",
        Some("resizeHorizontal") => "resizeHorizontal",
        Some("resizeVertical") => "resizeVertical",
        _ => "arrow",
    }
}

/// Maps allowed notice codes to static safe messages so helper text can never leak paths or secrets.
fn sanitize_notice(raw_code: &str) -> Option<(&'static str, &'static str)> {
    match raw_code {
        "uipi_blocked" => Some((
            "uipi_blocked",
            "Input is temporarily blocked by an elevated window.",
        )),
        "uipi_cleared" => Some(("uipi_cleared", "Elevated window input block cleared.")),
        "permission_lost" => Some((
            "permission_lost",
            "Remote Desktop permissions were revoked on the host.",
        )),
        "encoder_fallback" => Some(("encoder_fallback", "Switched to software video encoding.")),
        "display_asleep" => Some((
            "display_asleep",
            "Host display is asleep and could not be woken.",
        )),
        "no_active_display" => Some((
            "no_active_display",
            "No active display is available on the host computer.",
        )),
        "screen_saver_view_only" => Some((
            "screen_saver_view_only",
            "Screen saver is active; session is view-only.",
        )),
        "screen_saver_protected" => Some((
            "screen_saver_protected",
            "Password-protected screen saver is active.",
        )),
        "screen_saver_active" => {
            Some(("screen_saver_active", "Screen saver is active on the host."))
        }
        "screen_saver_cleared" => Some(("screen_saver_cleared", "Screen saver cleared.")),
        "screen_locked" => Some(("screen_locked", "Host screen is locked.")),
        "screen_unlocked" => Some(("screen_unlocked", "Host screen is unlocked.")),
        _ => None,
    }
}

fn sanitize_u64_field(obj: &Map<String, Value>, key: &str, max: u64) -> Option<u64> {
    let val = obj.get(key)?;
    if let Some(u) = val.as_u64() {
        return (u <= max).then_some(u);
    }
    let f = val.as_f64()?;
    if f.is_finite() && f >= 0.0 && f <= max as f64 {
        Some((f.round() as u64).min(max))
    } else {
        None
    }
}

fn sanitize_f64_field(obj: &Map<String, Value>, key: &str, max: f64) -> Option<f64> {
    let n = obj.get(key)?.as_f64()?;
    if n.is_finite() && n >= 0.0 && n <= max {
        Some(normalize_zero(n))
    } else {
        None
    }
}

fn sanitize_stats(obj: &Map<String, Value>) -> Option<Value> {
    let fps = sanitize_f64_field(obj, "fps", 1_000.0)?;
    let bitrate_bps = sanitize_u64_field(obj, "bitrateBps", 10_000_000_000)?;
    let estimated_bandwidth_bps = sanitize_u64_field(obj, "estimatedBandwidthBps", 10_000_000_000)?;
    let width = sanitize_u64_field(obj, "width", MAX_DISPLAY_DIMENSION)?;
    let height = sanitize_u64_field(obj, "height", MAX_DISPLAY_DIMENSION)?;
    let rtt_ms = sanitize_f64_field(obj, "rttMs", MAX_STATS_MS)?;
    let min_rtt_ms = sanitize_f64_field(obj, "minRttMs", MAX_STATS_MS)?;
    let queue_delay_ms = sanitize_f64_field(obj, "queueDelayMs", MAX_STATS_MS)?;
    let decode_ms = sanitize_f64_field(obj, "decodeMs", MAX_STATS_MS)?;
    let in_flight_frames = sanitize_u64_field(obj, "inFlightFrames", MAX_SAFE_INTEGER)?;
    let in_flight_bytes = sanitize_u64_field(obj, "inFlightBytes", MAX_SAFE_INTEGER)?;
    let dropped_frames = sanitize_u64_field(obj, "droppedFrames", MAX_SAFE_INTEGER)?;
    let keyframes_last_minute = sanitize_u64_field(obj, "keyframesLastMinute", MAX_SAFE_INTEGER)?;

    let idr = obj.get("idrReasons")?.as_object()?;
    let idr_initial = sanitize_u64_field(idr, "initial", MAX_SAFE_INTEGER)?;
    let idr_reconfigure = sanitize_u64_field(idr, "reconfigure", MAX_SAFE_INTEGER)?;
    let idr_viewer = sanitize_u64_field(idr, "viewerRequest", MAX_SAFE_INTEGER)?;
    let idr_drop = sanitize_u64_field(idr, "postEncodeDrop", MAX_SAFE_INTEGER)?;

    let timing = obj.get("timing")?.as_object()?;
    let capture_to_encode = sanitize_f64_field(timing, "captureToEncodeMs", MAX_STATS_MS)?;
    let encode_ms = sanitize_f64_field(timing, "encodeMs", MAX_STATS_MS)?;
    let encode_to_send = sanitize_f64_field(timing, "encodeToSendMs", MAX_STATS_MS)?;
    let send_ms = sanitize_f64_field(timing, "sendMs", MAX_STATS_MS)?;

    let hardware = obj.get("hardware")?.as_bool()?;
    let local_cursor = obj.get("localCursor")?.as_bool()?;

    Some(json!({
        "type": "session.stats",
        "fps": fps,
        "bitrateBps": bitrate_bps,
        "estimatedBandwidthBps": estimated_bandwidth_bps,
        "width": width,
        "height": height,
        "rttMs": rtt_ms,
        "minRttMs": min_rtt_ms,
        "queueDelayMs": queue_delay_ms,
        "decodeMs": decode_ms,
        "inFlightFrames": in_flight_frames,
        "inFlightBytes": in_flight_bytes,
        "droppedFrames": dropped_frames,
        "keyframesLastMinute": keyframes_last_minute,
        "idrReasons": {
            "initial": idr_initial,
            "reconfigure": idr_reconfigure,
            "viewerRequest": idr_viewer,
            "postEncodeDrop": idr_drop,
        },
        "timing": {
            "captureToEncodeMs": capture_to_encode,
            "encodeMs": encode_ms,
            "encodeToSendMs": encode_to_send,
            "sendMs": send_ms,
        },
        "hardware": hardware,
        "localCursor": local_cursor,
    }))
}

/// Strictly validates and sanitizes a plugin->host control message.
/// Unknown types, clipboard data, and unvalidated fields are dropped.
pub(super) fn parse_plugin_control(val: &Value) -> Option<PluginControl> {
    let obj = val.as_object()?;
    let msg_type = obj.get("type")?.as_str()?;
    match msg_type {
        "session.ready" => {
            let viewer_id = obj
                .get("viewerId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let displays = obj
                .get("displays")
                .and_then(Value::as_array)
                .map(|arr| sanitize_displays(arr))
                .unwrap_or_default();
            let active_display_index = obj.get("activeDisplayIndex").and_then(parse_display_index);
            let codec = obj
                .get("codec")
                .and_then(Value::as_str)
                .and_then(Codec::parse);
            let hardware = obj.get("hardware").and_then(Value::as_bool);
            let width = obj
                .get("width")
                .and_then(Value::as_u64)
                .filter(|&n| (1..=MAX_DISPLAY_DIMENSION).contains(&n));
            let height = obj
                .get("height")
                .and_then(Value::as_u64)
                .filter(|&n| (1..=MAX_DISPLAY_DIMENSION).contains(&n));
            Some(PluginControl::SessionReady {
                viewer_id,
                displays,
                active_display_index,
                codec,
                hardware,
                width,
                height,
            })
        }
        "displays.changed" => {
            let raw_displays = obj.get("displays")?.as_array()?;
            let displays = sanitize_displays(raw_displays);
            let requested = obj
                .get("activeDisplayIndex")
                .and_then(parse_display_index)
                .unwrap_or(0);
            let active_display_index = if displays.iter().any(|d| d.index == requested) {
                requested
            } else {
                displays.first().map(|d| d.index).unwrap_or(0)
            };
            Some(PluginControl::DisplaysChanged {
                displays,
                active_display_index,
            })
        }
        "cursor.state" => {
            let x = obj
                .get("x")?
                .as_f64()
                .filter(|n| n.is_finite())?
                .clamp(0.0, 1.0);
            let y = obj
                .get("y")?
                .as_f64()
                .filter(|n| n.is_finite())?
                .clamp(0.0, 1.0);
            let visible = obj.get("visible")?.as_bool()?;
            let shape = sanitize_cursor_shape(obj.get("shape").and_then(Value::as_str));
            Some(PluginControl::CursorState {
                x: normalize_zero(x),
                y: normalize_zero(y),
                visible,
                shape,
            })
        }
        "notice" => {
            let raw_code = obj.get("code")?.as_str()?;
            let (code, message) = sanitize_notice(raw_code)?;
            Some(PluginControl::Notice { code, message })
        }
        "session.stats" => Some(PluginControl::SessionStats(sanitize_stats(obj)?)),
        _ => None,
    }
}

pub(super) fn build_session_closed(viewer_id: &str, reason: CloseReason) -> Value {
    json!({
        "type": "session.closed",
        "viewerId": viewer_id,
        "reason": reason.as_str(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseReason {
    PluginStopped,
    IdleTimeout,
}

impl CloseReason {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::PluginStopped => "plugin_stopped",
            Self::IdleTimeout => "idle_timeout",
        }
    }
}
