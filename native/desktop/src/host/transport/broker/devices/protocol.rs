//! Wire protocol parsing, strict field/range validation, text/name sanitization,
//! bounded PNG/JPEG header inspection, and non-overwriting capture file writers
//! for the local `devices` broker service.

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use kettu_host_core::desktop::runtime::builtin::redact_tool_text;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use time::{OffsetDateTime, UtcOffset};

pub(super) const MAX_DEVICE_PNG_BYTES: usize = 3 * 1024 * 1024;
pub(super) const MAX_DEVICE_IMAGE_DIMENSION: u32 = 8_192;
pub(super) const MAX_DEVICE_IMAGE_PIXELS: u64 = 12_000_000;
pub(super) const MAX_DEVICE_TEXT_CHARS: usize = 512;
pub(super) const MAX_DEVICE_TEXT_BYTES: usize = 4_096;
pub(super) const MAX_SCROLL_DELTA: f64 = 10_000.0;
pub(super) const MAX_DEVICES: usize = 128;
pub(super) const MAX_RAW_ID_CHARS: usize = 256;
pub(super) const MAX_SESSION_ID_CHARS: usize = 256;
pub(super) const MAX_NAME_CHARS: usize = 120;
pub(super) const MAX_OS_VERSION_CHARS: usize = 40;
pub(super) const MAX_HOLDER_TITLE_CHARS: usize = 120;
pub(super) const MAX_AGENT_NAME_CHARS: usize = 80;
pub(super) const MAX_CAPTURE_TRIES: usize = 1_000;
pub(super) const SESSION_DEVICE_LIMIT: usize = 4;
const MAX_INSPECT_CHUNKS: usize = 128;
const MAX_SAFE_NAME_BYTES: usize = 180;
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

const DEVICE_PROBLEMS: &[&str] = &[
    "xcode-missing",
    "apple-silicon-required",
    "android-sdk-missing",
    "developer-mode-off",
    "not-paired",
    "ddi-not-mounted",
    "usb-required",
    "ios-27-for-input",
    "runner-unsigned",
    "runner-untrusted",
    "ui-automation-off",
    "usb-debugging-unauthorized",
    "offline",
];

const ALLOWED_KEY_CODES: &[&str] = &[
    "Enter",
    "NumpadEnter",
    "Backspace",
    "Delete",
    "Tab",
    "Escape",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "PageUp",
    "PageDown",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DevicePlatform {
    Android,
    Ios,
}

impl DevicePlatform {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceKind {
    Emulator,
    Simulator,
    Physical,
}

impl DeviceKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Emulator => "emulator",
            Self::Simulator => "simulator",
            Self::Physical => "physical",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceState {
    Booted,
    Booting,
    Shutdown,
    Connected,
    Unavailable,
}

impl DeviceState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Booted => "booted",
            Self::Booting => "booting",
            Self::Shutdown => "shutdown",
            Self::Connected => "connected",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceHolder {
    Free,
    Here,
    Other,
}

impl DeviceHolder {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Here => "here",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceControlKind {
    Idle,
    Agent,
    You,
}

impl DeviceControlKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Agent => "agent",
            Self::You => "you",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceAppearance {
    Light,
    Dark,
}

impl DeviceAppearance {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceStreamState {
    Starting,
    Live,
    Stopped,
    Error,
}

impl DeviceStreamState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Live => "live",
            Self::Stopped => "stopped",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceOrientation {
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

impl DeviceOrientation {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::PortraitUpsideDown => "portrait_upside_down",
            Self::LandscapeLeft => "landscape_left",
            Self::LandscapeRight => "landscape_right",
        }
    }

    pub(super) fn from_wire(raw: &str) -> Self {
        match raw {
            "portrait_upside_down" => Self::PortraitUpsideDown,
            "landscape_left" | "landscape" => Self::LandscapeLeft,
            "landscape_right" => Self::LandscapeRight,
            _ => Self::Portrait,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DeviceScreen {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) orientation: DeviceOrientation,
    pub(super) codec: String,
}

impl DeviceScreen {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "width": self.width,
            "height": self.height,
            "orientation": self.orientation.as_str(),
            "codec": self.codec,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TouchPhase {
    Begin,
    Move,
    End,
}

impl TouchPhase {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Move => "move",
            Self::End => "end",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyPhase {
    Down,
    Up,
}

impl KeyPhase {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WireDeviceButton {
    Home,
    Back,
    Recents,
    Lock,
    Rotate,
    VolumeUp,
    VolumeDown,
}

impl WireDeviceButton {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Back => "back",
            Self::Recents => "recents",
            Self::Lock => "lock",
            Self::Rotate => "rotate",
            Self::VolumeUp => "volumeUp",
            Self::VolumeDown => "volumeDown",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum WireDeviceInput {
    Tap {
        x: f64,
        y: f64,
    },
    Touch {
        phase: TouchPhase,
        x: f64,
        y: f64,
        finger: Option<u8>,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    Button(WireDeviceButton),
    Text(String),
    Key {
        phase: KeyPhase,
        code: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ParsedRequest {
    List,
    WatchList,
    UnwatchList,
    Open {
        device_id: String,
        revision: u64,
    },
    Move {
        device_id: String,
        revision: u64,
    },
    Shutdown {
        device_id: String,
        revision: u64,
    },
    TakeOver {
        device_id: String,
        revision: u64,
    },
    HandBack {
        device_id: String,
        revision: u64,
    },
    Close {
        device_id: String,
        revision: u64,
        shutdown: bool,
    },
    Appearance {
        device_id: String,
        revision: u64,
    },
    SetAppearance {
        device_id: String,
        revision: u64,
        appearance: DeviceAppearance,
    },
    Watch {
        device_id: String,
        revision: u64,
    },
    Unwatch {
        device_id: Option<String>,
    },
    Ack {
        device_id: String,
        seq: u64,
    },
    Capture {
        device_id: String,
        revision: u64,
    },
    SaveScreenshot {
        device_id: String,
        revision: u64,
    },
    StartRecording {
        device_id: String,
        revision: u64,
    },
    StopRecording {
        device_id: Option<String>,
    },
    Input {
        device_id: String,
        revision: u64,
        input: WireDeviceInput,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WireDeviceEnvironment {
    pub(super) android: bool,
    pub(super) ios: bool,
    pub(super) ios_stream: bool,
    pub(super) problems: Vec<String>,
}

impl WireDeviceEnvironment {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "android": self.android,
            "ios": self.ios,
            "iosStream": self.ios_stream,
            "problems": self.problems,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WireDeviceItem {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) platform: DevicePlatform,
    pub(super) kind: DeviceKind,
    pub(super) state: DeviceState,
    pub(super) os_version: Option<String>,
    pub(super) holder: DeviceHolder,
    pub(super) holder_title: Option<String>,
    pub(super) holder_status: Option<String>,
    pub(super) booted_by_host: bool,
    pub(super) input: bool,
    pub(super) control: DeviceControlKind,
    pub(super) agent_name: Option<String>,
    pub(super) problems: Vec<String>,
}

impl WireDeviceItem {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::with_capacity(14);
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        obj.insert(
            "platform".into(),
            Value::String(self.platform.as_str().into()),
        );
        obj.insert("kind".into(), Value::String(self.kind.as_str().into()));
        obj.insert("state".into(), Value::String(self.state.as_str().into()));
        if let Some(os_version) = &self.os_version {
            obj.insert("osVersion".into(), Value::String(os_version.clone()));
        }
        obj.insert("holder".into(), Value::String(self.holder.as_str().into()));
        if let Some(title) = &self.holder_title {
            obj.insert("holderTitle".into(), Value::String(title.clone()));
        }
        if let Some(status) = &self.holder_status {
            obj.insert("holderStatus".into(), Value::String(status.clone()));
        }
        obj.insert("bootedByHost".into(), Value::Bool(self.booted_by_host));
        obj.insert("input".into(), Value::Bool(self.input));
        obj.insert(
            "control".into(),
            Value::String(self.control.as_str().into()),
        );
        if let Some(agent_name) = &self.agent_name {
            obj.insert("agentName".into(), Value::String(agent_name.clone()));
        }
        obj.insert(
            "problems".into(),
            Value::Array(
                self.problems
                    .iter()
                    .map(|p| Value::String(p.clone()))
                    .collect(),
            ),
        );
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WireSavedCapture {
    pub(super) kind: &'static str,
    pub(super) path: String,
    pub(super) file_name: String,
}

impl WireSavedCapture {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "path": self.path,
            "fileName": self.file_name,
        })
    }
}

fn assert_allowed_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> ResultOf<()> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_revision(value: Option<&Value>) -> ResultOf<u64> {
    let val = value.ok_or("invalid_request")?;
    let n = val.as_u64().ok_or("invalid_request")?;
    if n < 1 || n > MAX_SAFE_INT {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_seq(value: Option<&Value>) -> ResultOf<u64> {
    let val = value.ok_or("invalid_request")?;
    let n = val.as_u64().ok_or("invalid_request")?;
    if n > MAX_SAFE_INT {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_opaque_device_id(value: Option<&Value>) -> ResultOf<String> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if s.is_empty() || s.len() > 64 || s.chars().any(char::is_control) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_optional_confirmed(value: Option<&Value>) -> ResultOf<()> {
    match value {
        None | Some(Value::Bool(true)) => Ok(()),
        Some(Value::Bool(false)) => Err("operation_restricted"),
        Some(_) => Err("invalid_request"),
    }
}

fn parse_optional_bool(value: Option<&Value>) -> ResultOf<bool> {
    match value {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err("invalid_request"),
    }
}

fn parse_unit_coord(value: Option<&Value>) -> ResultOf<f64> {
    let n = value.and_then(Value::as_f64).ok_or("invalid_request")?;
    if !n.is_finite() || !(0.0..=1.0).contains(&n) {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_scroll_delta(value: Option<&Value>) -> ResultOf<f64> {
    let n = value.and_then(Value::as_f64).ok_or("invalid_request")?;
    if !n.is_finite() || n.abs() > MAX_SCROLL_DELTA {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_wire_input(raw: Option<&Value>) -> ResultOf<WireDeviceInput> {
    let obj = raw.and_then(Value::as_object).ok_or("invalid_request")?;
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match kind {
        "tap" => {
            assert_allowed_keys(obj, &["type", "x", "y"])?;
            Ok(WireDeviceInput::Tap {
                x: parse_unit_coord(obj.get("x"))?,
                y: parse_unit_coord(obj.get("y"))?,
            })
        }
        "touch" => {
            assert_allowed_keys(obj, &["type", "phase", "x", "y", "finger"])?;
            let phase = match obj.get("phase").and_then(Value::as_str) {
                Some("begin") => TouchPhase::Begin,
                Some("move") => TouchPhase::Move,
                Some("end") => TouchPhase::End,
                _ => return Err("invalid_request"),
            };
            let finger = match obj.get("finger") {
                None => None,
                Some(v) => {
                    let n = v.as_u64().ok_or("invalid_request")?;
                    if n > 9 {
                        return Err("invalid_request");
                    }
                    Some(n as u8)
                }
            };
            Ok(WireDeviceInput::Touch {
                phase,
                x: parse_unit_coord(obj.get("x"))?,
                y: parse_unit_coord(obj.get("y"))?,
                finger,
            })
        }
        "scroll" => {
            assert_allowed_keys(obj, &["type", "x", "y", "dx", "dy"])?;
            Ok(WireDeviceInput::Scroll {
                x: parse_unit_coord(obj.get("x"))?,
                y: parse_unit_coord(obj.get("y"))?,
                dx: parse_scroll_delta(obj.get("dx"))?,
                dy: parse_scroll_delta(obj.get("dy"))?,
            })
        }
        "button" => {
            assert_allowed_keys(obj, &["type", "button"])?;
            let button = match obj.get("button").and_then(Value::as_str) {
                Some("home") => WireDeviceButton::Home,
                Some("back") => WireDeviceButton::Back,
                Some("recents") => WireDeviceButton::Recents,
                Some("lock") => WireDeviceButton::Lock,
                Some("rotate") => WireDeviceButton::Rotate,
                Some("volumeUp") => WireDeviceButton::VolumeUp,
                Some("volumeDown") => WireDeviceButton::VolumeDown,
                _ => return Err("invalid_request"),
            };
            Ok(WireDeviceInput::Button(button))
        }
        "text" => {
            assert_allowed_keys(obj, &["type", "text"])?;
            let text = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if text.is_empty() {
                return Err("empty_text");
            }
            if text.chars().any(char::is_control) {
                return Err("invalid_request");
            }
            if text.chars().count() > MAX_DEVICE_TEXT_CHARS || text.len() > MAX_DEVICE_TEXT_BYTES {
                return Err("text_too_long");
            }
            Ok(WireDeviceInput::Text(text.to_owned()))
        }
        "key" => {
            assert_allowed_keys(obj, &["type", "phase", "code"])?;
            let phase = match obj.get("phase").and_then(Value::as_str) {
                Some("down") => KeyPhase::Down,
                Some("up") => KeyPhase::Up,
                _ => return Err("invalid_request"),
            };
            let code = obj
                .get("code")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if !ALLOWED_KEY_CODES.contains(&code) {
                return Err("invalid_request");
            }
            Ok(WireDeviceInput::Key {
                phase,
                code: code.to_owned(),
            })
        }
        _ => Err("invalid_request"),
    }
}

pub(super) fn parse_request(data: &Value) -> ResultOf<ParsedRequest> {
    let obj = data.as_object().ok_or("invalid_request")?;
    // Clients bind a session strictly through the row id; reject any wire-supplied sessionId.
    if obj.contains_key("sessionId") {
        return Err("unexpected_field");
    }
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match action {
        "list" => {
            assert_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::List)
        }
        "watchList" => {
            assert_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::WatchList)
        }
        "unwatchList" => {
            assert_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::UnwatchList)
        }
        "open" | "move" | "shutdown" | "takeOver" | "handBack" => {
            assert_allowed_keys(obj, &["action", "deviceId", "revision", "confirmed"])?;
            parse_optional_confirmed(obj.get("confirmed"))?;
            let device_id = parse_opaque_device_id(obj.get("deviceId"))?;
            let revision = parse_revision(obj.get("revision"))?;
            Ok(match action {
                "open" => ParsedRequest::Open {
                    device_id,
                    revision,
                },
                "move" => ParsedRequest::Move {
                    device_id,
                    revision,
                },
                "shutdown" => ParsedRequest::Shutdown {
                    device_id,
                    revision,
                },
                "takeOver" => ParsedRequest::TakeOver {
                    device_id,
                    revision,
                },
                _ => ParsedRequest::HandBack {
                    device_id,
                    revision,
                },
            })
        }
        "close" => {
            assert_allowed_keys(
                obj,
                &["action", "deviceId", "revision", "shutdown", "confirmed"],
            )?;
            parse_optional_confirmed(obj.get("confirmed"))?;
            Ok(ParsedRequest::Close {
                device_id: parse_opaque_device_id(obj.get("deviceId"))?,
                revision: parse_revision(obj.get("revision"))?,
                shutdown: parse_optional_bool(obj.get("shutdown"))?,
            })
        }
        "appearance" | "watch" | "capture" | "saveScreenshot" | "startRecording" => {
            assert_allowed_keys(obj, &["action", "deviceId", "revision"])?;
            let device_id = parse_opaque_device_id(obj.get("deviceId"))?;
            let revision = parse_revision(obj.get("revision"))?;
            Ok(match action {
                "appearance" => ParsedRequest::Appearance {
                    device_id,
                    revision,
                },
                "watch" => ParsedRequest::Watch {
                    device_id,
                    revision,
                },
                "capture" => ParsedRequest::Capture {
                    device_id,
                    revision,
                },
                "saveScreenshot" => ParsedRequest::SaveScreenshot {
                    device_id,
                    revision,
                },
                _ => ParsedRequest::StartRecording {
                    device_id,
                    revision,
                },
            })
        }
        "setAppearance" => {
            assert_allowed_keys(obj, &["action", "deviceId", "revision", "appearance"])?;
            let appearance = match obj.get("appearance").and_then(Value::as_str) {
                Some("light") => DeviceAppearance::Light,
                Some("dark") => DeviceAppearance::Dark,
                _ => return Err("invalid_request"),
            };
            Ok(ParsedRequest::SetAppearance {
                device_id: parse_opaque_device_id(obj.get("deviceId"))?,
                revision: parse_revision(obj.get("revision"))?,
                appearance,
            })
        }
        "unwatch" | "stopRecording" => {
            assert_allowed_keys(obj, &["action", "deviceId"])?;
            let device_id = match obj.get("deviceId") {
                None => None,
                Some(v) => Some(parse_opaque_device_id(Some(v))?),
            };
            Ok(if action == "unwatch" {
                ParsedRequest::Unwatch { device_id }
            } else {
                ParsedRequest::StopRecording { device_id }
            })
        }
        "ack" => {
            assert_allowed_keys(obj, &["action", "deviceId", "seq"])?;
            Ok(ParsedRequest::Ack {
                device_id: parse_opaque_device_id(obj.get("deviceId"))?,
                seq: parse_seq(obj.get("seq"))?,
            })
        }
        "input" => {
            assert_allowed_keys(obj, &["action", "deviceId", "revision", "input"])?;
            Ok(ParsedRequest::Input {
                device_id: parse_opaque_device_id(obj.get("deviceId"))?,
                revision: parse_revision(obj.get("revision"))?,
                input: parse_wire_input(obj.get("input"))?,
            })
        }
        _ => Err("unsupported_op"),
    }
}

pub(super) fn is_valid_opaque_handle(handle: &str) -> bool {
    let Some(hex) = handle.strip_prefix("dev_") else {
        return false;
    };
    hex.len() == 12
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn generate_opaque_handle() -> ResultOf<String> {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    let mut out = String::with_capacity(16);
    out.push_str("dev_");
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

pub(super) fn is_valid_raw_device_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_RAW_ID_CHARS && !value.chars().any(char::is_control)
}

pub(super) fn is_valid_session_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_SESSION_ID_CHARS && !value.chars().any(char::is_control)
}

pub(super) fn is_running_device(state: DeviceState, problems: &[String]) -> bool {
    problems.is_empty() && matches!(state, DeviceState::Booted | DeviceState::Connected)
}

pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let mut filtered = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            continue;
        }
        if ch.is_control() {
            filtered.push(' ');
        } else {
            filtered.push(ch);
        }
    }
    let collapsed: String = filtered.split_whitespace().collect::<Vec<_>>().join(" ");
    let redacted = redact_tool_text(&collapsed);
    let trimmed = redacted.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(max_chars).collect()
    }
}

pub(super) fn sanitize_problems<S: AsRef<str>>(raw: &[S]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let code = item.as_ref();
        if DEVICE_PROBLEMS.contains(&code) && seen.insert(code) {
            out.push(code.to_owned());
        }
    }
    out
}

fn fallback_device_name(platform: DevicePlatform, kind: DeviceKind) -> &'static str {
    match (platform, kind) {
        (DevicePlatform::Ios, DeviceKind::Simulator) => "iOS simulator",
        (DevicePlatform::Ios, _) => "iOS device",
        (DevicePlatform::Android, DeviceKind::Emulator) => "Android emulator",
        (DevicePlatform::Android, _) => "Android device",
    }
}

pub(super) fn safe_device_name(
    raw_name: &str,
    raw_id: &str,
    platform: DevicePlatform,
    kind: DeviceKind,
) -> String {
    let cleaned = sanitize_single_line(raw_name, MAX_NAME_CHARS);
    if cleaned.is_empty() {
        return fallback_device_name(platform, kind).to_owned();
    }
    if let Some((prefix, target)) = raw_id.split_once(':')
        && matches!(prefix, "android" | "ios" | "ios-sim")
        && !target.is_empty()
        && (cleaned.eq_ignore_ascii_case(target) || cleaned.eq_ignore_ascii_case(raw_id))
    {
        return fallback_device_name(platform, kind).to_owned();
    }
    cleaned
}

fn read_be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let slice = bytes.get(at..at + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn dims_within_limit(width: u32, height: u32) -> bool {
    width >= 1
        && height >= 1
        && width <= MAX_DEVICE_IMAGE_DIMENSION
        && height <= MAX_DEVICE_IMAGE_DIMENSION
        && u64::from(width) * u64::from(height) <= MAX_DEVICE_IMAGE_PIXELS
}

fn inspect_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    if read_be_u32(bytes, 8) != Some(13) || bytes.get(12..16) != Some(b"IHDR".as_slice()) {
        return None;
    }
    let width = read_be_u32(bytes, 16)?;
    let height = read_be_u32(bytes, 20)?;
    if !dims_within_limit(width, height) {
        return None;
    }
    let mut pos = 8usize;
    let mut chunks = 0usize;
    while pos + 12 <= bytes.len() && chunks < MAX_INSPECT_CHUNKS {
        chunks += 1;
        let chunk_len = read_be_u32(bytes, pos)? as usize;
        let chunk_type = bytes.get(pos + 4..pos + 8)?;
        let next = pos.checked_add(12)?.checked_add(chunk_len)?;
        if next > bytes.len() || next <= pos {
            return None;
        }
        // Reject animated PNGs (APNG).
        if chunk_type == b"acTL" {
            return None;
        }
        if chunk_type == b"IDAT" || chunk_type == b"IEND" {
            break;
        }
        pos = next;
    }
    Some((width, height))
}

fn inspect_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 || bytes[2] != 0xff {
        return None;
    }
    let mut pos = 2usize;
    let mut segments = 0usize;
    while pos + 1 < bytes.len() && segments < MAX_INSPECT_CHUNKS * 4 {
        segments += 1;
        if bytes[pos] != 0xff {
            return None;
        }
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        if pos >= bytes.len() {
            return None;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let seg_len = read_be_u16(bytes, pos)? as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            return None;
        }
        let is_sof = matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        );
        if is_sof {
            if seg_len < 7 {
                return None;
            }
            let height = u32::from(read_be_u16(bytes, pos + 3)?);
            let width = u32::from(read_be_u16(bytes, pos + 5)?);
            return dims_within_limit(width, height).then_some((width, height));
        }
        pos += seg_len;
    }
    None
}

pub(super) fn validate_image_bytes(mime: &str, bytes: &[u8]) -> ResultOf<(u32, u32, String)> {
    if bytes.is_empty() || bytes.len() > MAX_DEVICE_PNG_BYTES {
        return Err("request_failed");
    }
    let (width, height) = match mime {
        "image/png" => inspect_png_dimensions(bytes).ok_or("request_failed")?,
        "image/jpeg" => inspect_jpeg_dimensions(bytes).ok_or("request_failed")?,
        _ => return Err("request_failed"),
    };
    Ok((width, height, STANDARD.encode(bytes)))
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let trimmed = stem.trim_end_matches(' ');
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "conin$"
            | "conout$"
            | "clock$"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

pub(super) fn safe_file_name(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control()
            || matches!(
                ch,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
        {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c| c == '.' || c == ' ');
    let mut out = String::new();
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > MAX_SAFE_NAME_BYTES {
            break;
        }
        out.push(ch);
    }
    let out = out.trim_matches(|c| c == '.' || c == ' ').to_owned();
    let base_stem = out.split('.').next().unwrap_or("");
    if out.is_empty() || is_windows_reserved_stem(base_stem) {
        fallback.to_owned()
    } else {
        out
    }
}

pub(super) fn capture_file_name(device_name: &str, kind: &str, now_ms: i64) -> String {
    let utc = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now_ms) * 1_000_000)
        .unwrap_or_else(|_| OffsetDateTime::now_utc());
    let local = UtcOffset::current_local_offset()
        .map(|offset| utc.to_offset(offset))
        .unwrap_or(utc);
    let safe = safe_file_name(device_name, "Device");
    format!(
        "{safe} {:04}-{:02}-{:02} at {:02}.{:02}.{:02}.{kind}",
        local.year(),
        local.month() as u8,
        local.day(),
        local.hour(),
        local.minute(),
        local.second(),
    )
}

pub(super) fn default_downloads_dir() -> PathBuf {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(PathBuf::from);
    home.filter(|p| !p.as_os_str().is_empty())
        .map(|h| h.join("Downloads"))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(super) fn write_unique_capture(
    folder: &Path,
    device_name: &str,
    kind: &'static str,
    bytes: &[u8],
    now_ms: i64,
) -> ResultOf<WireSavedCapture> {
    fs::create_dir_all(folder).map_err(|_| "request_failed")?;
    let base_name = capture_file_name(device_name, kind, now_ms);
    let suffix = format!(".{kind}");
    let stem = base_name.strip_suffix(&suffix).unwrap_or(&base_name);
    for attempt in 1..=MAX_CAPTURE_TRIES {
        let file_name = if attempt == 1 {
            base_name.clone()
        } else {
            format!("{stem} {attempt}.{kind}")
        };
        let file_path = folder.join(&file_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file_path)
        {
            Ok(mut file) => {
                file.write_all(bytes).map_err(|_| "request_failed")?;
                return Ok(WireSavedCapture {
                    kind,
                    path: file_path.to_string_lossy().into_owned(),
                    file_name,
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("request_failed"),
        }
    }
    Err("request_failed")
}
