//! Wire protocol types, strict request builders, response/push validation, and
//! localized error/problem copy for the local `devices` desktop service.
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ui::Theme;

pub(crate) const MAX_TEXT_INPUT_CHARS: usize = 512;
pub(crate) const MAX_TEXT_INPUT_BYTES: usize = 4_096;
const MAX_SCROLL_DELTA: f64 = 10_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeviceAction {
    List,
    WatchList,
    UnwatchList,
    Open,
    Move,
    Close,
    Shutdown,
    TakeOver,
    HandBack,
    Appearance,
    SetAppearance,
    Watch,
    Unwatch,
    Ack,
    Capture,
    SaveScreenshot,
    StartRecording,
    StopRecording,
    Input,
}

impl DeviceAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::WatchList => "watchList",
            Self::UnwatchList => "unwatchList",
            Self::Open => "open",
            Self::Move => "move",
            Self::Close => "close",
            Self::Shutdown => "shutdown",
            Self::TakeOver => "takeOver",
            Self::HandBack => "handBack",
            Self::Appearance => "appearance",
            Self::SetAppearance => "setAppearance",
            Self::Watch => "watch",
            Self::Unwatch => "unwatch",
            Self::Ack => "ack",
            Self::Capture => "capture",
            Self::SaveScreenshot => "saveScreenshot",
            Self::StartRecording => "startRecording",
            Self::StopRecording => "stopRecording",
            Self::Input => "input",
        }
    }

    /// Actions that return the cached device snapshot without incrementing the host revision.
    pub(crate) fn keeps_revision(self) -> bool {
        matches!(
            self,
            Self::Appearance
                | Self::SetAppearance
                | Self::Watch
                | Self::Unwatch
                | Self::UnwatchList
                | Self::Ack
                | Self::SaveScreenshot
                | Self::StartRecording
                | Self::StopRecording
        )
    }

    /// Actions that represent a blocking lifecycle/user mutation rather than background control
    /// or streaming input (`Input` serializes in FIFO order on the host without blocking drags).
    pub(crate) fn is_mutating(self) -> bool {
        matches!(
            self,
            Self::Open
                | Self::Move
                | Self::Close
                | Self::Shutdown
                | Self::TakeOver
                | Self::HandBack
                | Self::SaveScreenshot
                | Self::StartRecording
                | Self::StopRecording
                | Self::Capture
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DevicePlatform {
    Android,
    Ios,
}

impl DevicePlatform {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Android => "Android",
            Self::Ios => "iOS",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeviceKind {
    Emulator,
    Simulator,
    Physical,
}

impl DeviceKind {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Emulator => t.tr("Emulator", "模拟器"),
            Self::Simulator => t.tr("Simulator", "模拟器"),
            Self::Physical => t.tr("Device", "真机"),
        }
    }

    pub(crate) fn is_virtual(self) -> bool {
        matches!(self, Self::Emulator | Self::Simulator)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeviceState {
    Booted,
    Booting,
    Shutdown,
    Connected,
    Unavailable,
}

impl DeviceState {
    pub(crate) fn is_ready(self) -> bool {
        matches!(self, Self::Booted | Self::Connected)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeviceHolder {
    Free,
    Here,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeviceControl {
    Idle,
    Agent,
    You,
    Asks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeviceAppearance {
    Light,
    Dark,
}

impl DeviceAppearance {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeviceStreamState {
    Starting,
    Live,
    Stopped,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FrameFormat {
    #[default]
    Png,
    Jpeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceButton {
    Back,
    Home,
    Recents,
    Lock,
    VolumeDown,
    VolumeUp,
    Rotate,
}

impl DeviceButton {
    pub(crate) fn for_platform(platform: DevicePlatform) -> &'static [Self] {
        match platform {
            DevicePlatform::Android => &[
                Self::Back,
                Self::Home,
                Self::Recents,
                Self::Lock,
                Self::VolumeDown,
                Self::VolumeUp,
                Self::Rotate,
            ],
            DevicePlatform::Ios => &[
                Self::Home,
                Self::Lock,
                Self::VolumeDown,
                Self::VolumeUp,
                Self::Rotate,
            ],
        }
    }

    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Home => "home",
            Self::Recents => "recents",
            Self::Lock => "lock",
            Self::VolumeDown => "volumeDown",
            Self::VolumeUp => "volumeUp",
            Self::Rotate => "rotate",
        }
    }

    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Back => "ArrowTurnBackwardIcon",
            Self::Home => "Home01Icon",
            Self::Recents => "DashboardSquare01Icon",
            Self::Lock => "SquareLock02Icon",
            Self::VolumeDown => "VolumeLowIcon",
            Self::VolumeUp => "VolumeHighIcon",
            Self::Rotate => "RotateClockwiseIcon",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Back => t.tr("Back", "返回"),
            Self::Home => t.tr("Home", "主屏幕"),
            Self::Recents => t.tr("Recents", "多任务"),
            Self::Lock => t.tr("Lock", "锁屏"),
            Self::VolumeDown => t.tr("Vol -", "音量减"),
            Self::VolumeUp => t.tr("Vol +", "音量加"),
            Self::Rotate => t.tr("Rotate", "旋转"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TouchPhase {
    Begin,
    Move,
    End,
}

impl TouchPhase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Move => "move",
            Self::End => "end",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyPhase {
    Down,
    Up,
}

impl KeyPhase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DeviceInputPayload {
    Touch { phase: TouchPhase, x: f64, y: f64 },
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
    Button(DeviceButton),
    Key { phase: KeyPhase, code: &'static str },
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextValidationError {
    Empty,
    TooLong,
    ControlChars,
}

impl TextValidationError {
    pub(crate) fn message(self, t: Theme) -> &'static str {
        match self {
            Self::Empty => t.tr("Enter text before sending.", "发送前请先输入文字。"),
            Self::TooLong => t.tr(
                "Text is limited to 512 characters.",
                "单次发送文字不能超过 512 个字符。",
            ),
            Self::ControlChars => t.tr(
                "Control characters are not allowed in device text input.",
                "设备文字输入不支持控制字符。",
            ),
        }
    }
}

pub(crate) fn validate_tap(x: f64, y: f64) -> Option<(f64, f64)> {
    if x.is_finite() && y.is_finite() && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
        Some((x, y))
    } else {
        None
    }
}

pub(crate) fn validate_text_input(text: &str) -> Result<String, TextValidationError> {
    let count = text.chars().count();
    if count == 0 {
        return Err(TextValidationError::Empty);
    }
    if count > MAX_TEXT_INPUT_CHARS || text.len() > MAX_TEXT_INPUT_BYTES {
        return Err(TextValidationError::TooLong);
    }
    if text.chars().any(char::is_control) {
        return Err(TextValidationError::ControlChars);
    }
    Ok(text.to_owned())
}

/// Requests never include `sessionId`; the host resolves the active session from row `id`.
pub(crate) fn build_list_request() -> Value {
    json!({ "action": "list" })
}

pub(crate) fn build_watch_list_request() -> Value {
    json!({ "action": "watchList" })
}

pub(crate) fn build_unwatch_list_request() -> Value {
    json!({ "action": "unwatchList" })
}

pub(crate) fn build_device_action_request(
    action: DeviceAction,
    device_id: &str,
    revision: u64,
) -> Value {
    json!({
        "action": action.as_str(),
        "deviceId": device_id,
        "revision": revision,
    })
}

pub(crate) fn build_set_appearance_request(
    device_id: &str,
    revision: u64,
    appearance: DeviceAppearance,
) -> Value {
    json!({
        "action": "setAppearance",
        "deviceId": device_id,
        "revision": revision,
        "appearance": appearance.as_str(),
    })
}

pub(crate) fn build_unwatch_request(device_id: Option<&str>) -> Value {
    match device_id {
        Some(id) => json!({ "action": "unwatch", "deviceId": id }),
        None => json!({ "action": "unwatch" }),
    }
}

pub(crate) fn build_ack_request(device_id: &str, seq: u64) -> Value {
    json!({
        "action": "ack",
        "deviceId": device_id,
        "seq": seq,
    })
}

pub(crate) fn build_stop_recording_request(device_id: Option<&str>) -> Value {
    match device_id {
        Some(id) => json!({ "action": "stopRecording", "deviceId": id }),
        None => json!({ "action": "stopRecording" }),
    }
}

pub(crate) fn build_input_request(
    device_id: &str,
    revision: u64,
    input: &DeviceInputPayload,
) -> Option<Value> {
    let payload = match input {
        DeviceInputPayload::Touch { phase, x, y } => {
            let (cx, cy) = validate_tap(*x, *y)?;
            json!({ "type": "touch", "phase": phase.as_str(), "x": cx, "y": cy })
        }
        DeviceInputPayload::Scroll { x, y, dx, dy } => {
            let (cx, cy) = validate_tap(*x, *y)?;
            if !dx.is_finite() || !dy.is_finite() {
                return None;
            }
            let cdx = dx.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA);
            let cdy = dy.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA);
            json!({ "type": "scroll", "x": cx, "y": cy, "dx": cdx, "dy": cdy })
        }
        DeviceInputPayload::Button(button) => {
            json!({ "type": "button", "button": button.wire_name() })
        }
        DeviceInputPayload::Key { phase, code } => {
            json!({ "type": "key", "phase": phase.as_str(), "code": code })
        }
        DeviceInputPayload::Text(text) => {
            let valid = validate_text_input(text).ok()?;
            json!({ "type": "text", "text": valid })
        }
    };
    Some(json!({
        "action": "input",
        "deviceId": device_id,
        "revision": revision,
        "input": payload,
    }))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceEnvironment {
    pub(crate) android: bool,
    pub(crate) ios: bool,
    pub(crate) ios_stream: bool,
    #[serde(default)]
    pub(crate) problems: Vec<String>,
}

impl DeviceEnvironment {
    pub(crate) fn needs_host_setup(&self) -> bool {
        !self.problems.is_empty() || (!self.android && !self.ios)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) platform: DevicePlatform,
    pub(crate) kind: DeviceKind,
    pub(crate) state: DeviceState,
    #[serde(default)]
    pub(crate) os_version: Option<String>,
    pub(crate) holder: DeviceHolder,
    #[serde(default)]
    pub(crate) holder_title: Option<String>,
    #[serde(default)]
    pub(crate) holder_status: Option<String>,
    #[serde(default)]
    pub(crate) booted_by_host: bool,
    pub(crate) input: bool,
    pub(crate) control: DeviceControl,
    #[serde(default)]
    pub(crate) agent_name: Option<String>,
    #[serde(default)]
    pub(crate) problems: Vec<String>,
}

impl DeviceEntry {
    pub(crate) fn can_capture(&self) -> bool {
        self.holder == DeviceHolder::Here && self.problems.is_empty() && self.state.is_ready()
    }

    pub(crate) fn can_interact(&self) -> bool {
        self.can_capture() && self.input && self.control != DeviceControl::Agent
    }

    pub(crate) fn os_summary(&self) -> String {
        match self.os_version.as_deref().map(str::trim) {
            Some(ver) if !ver.is_empty() => format!("{} {ver}", self.platform.label()),
            _ => self.platform.label().to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceScreenInfo {
    pub(crate) width: u32,
    pub(crate) height: u32,
    #[serde(default)]
    pub(crate) orientation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireDeviceStream {
    pub(crate) device_id: String,
    pub(crate) state: DeviceStreamState,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) screen: Option<DeviceScreenInfo>,
    #[serde(default)]
    pub(crate) can_record: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceRecording {
    pub(crate) device_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedCapture {
    pub(crate) kind: String,
    pub(crate) path: String,
    pub(crate) file_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawDeviceFrame {
    pub(crate) device_id: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    #[serde(alias = "png")]
    pub(crate) data: String,
    #[serde(default)]
    pub(crate) format: FrameFormat,
    #[serde(default)]
    pub(crate) seq: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DevicesResponse {
    pub(crate) action: DeviceAction,
    pub(crate) session: String,
    pub(crate) revision: u64,
    pub(crate) environment: DeviceEnvironment,
    pub(crate) devices: Vec<DeviceEntry>,
    #[serde(default)]
    pub(crate) frame: Option<RawDeviceFrame>,
    #[serde(default)]
    pub(crate) target_device_id: Option<String>,
    #[serde(default)]
    pub(crate) appearance: Option<DeviceAppearance>,
    #[serde(default)]
    pub(crate) stream: Option<WireDeviceStream>,
    #[serde(default)]
    pub(crate) recording: Option<DeviceRecording>,
    #[serde(default)]
    pub(crate) saved_capture: Option<SavedCapture>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DevicePushEvent {
    Changed {
        revision: u64,
        environment: DeviceEnvironment,
        devices: Vec<DeviceEntry>,
    },
    Opened {
        revision: u64,
        device_id: String,
        environment: DeviceEnvironment,
        devices: Vec<DeviceEntry>,
    },
    Stream(WireDeviceStream),
    Screen {
        device_id: String,
        screen: DeviceScreenInfo,
    },
    Frame(RawDeviceFrame),
    Act {
        device_id: String,
        at: Option<(f64, f64)>,
    },
    Recording(Option<DeviceRecording>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushChangedWire {
    session: String,
    revision: u64,
    environment: DeviceEnvironment,
    devices: Vec<DeviceEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushOpenedWire {
    session: String,
    revision: u64,
    device_id: String,
    environment: DeviceEnvironment,
    devices: Vec<DeviceEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushStreamWire {
    session: String,
    #[serde(flatten)]
    stream: WireDeviceStream,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushScreenWire {
    session: String,
    device_id: String,
    screen: DeviceScreenInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushFrameWire {
    session: String,
    #[serde(flatten)]
    frame: RawDeviceFrame,
}

#[derive(Deserialize)]
struct PushPointWire {
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushActWire {
    session: String,
    device_id: String,
    #[serde(default)]
    at: Option<PushPointWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushRecordingWire {
    session: String,
    #[serde(default)]
    recording: Option<DeviceRecording>,
}

pub(crate) fn parse_device_push_event(
    value: Value,
    expected_session: &str,
) -> Option<DevicePushEvent> {
    let kind = value.get("event")?.as_str()?;
    match kind {
        "changed" => {
            let wire: PushChangedWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session || wire.revision == 0 {
                return None;
            }
            Some(DevicePushEvent::Changed {
                revision: wire.revision,
                environment: wire.environment,
                devices: wire.devices,
            })
        }
        "opened" => {
            let wire: PushOpenedWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session || wire.revision == 0 || wire.device_id.is_empty() {
                return None;
            }
            Some(DevicePushEvent::Opened {
                revision: wire.revision,
                device_id: wire.device_id,
                environment: wire.environment,
                devices: wire.devices,
            })
        }
        "stream" => {
            let wire: PushStreamWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session || wire.stream.device_id.is_empty() {
                return None;
            }
            Some(DevicePushEvent::Stream(wire.stream))
        }
        "screen" => {
            let wire: PushScreenWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session || wire.device_id.is_empty() {
                return None;
            }
            Some(DevicePushEvent::Screen {
                device_id: wire.device_id,
                screen: wire.screen,
            })
        }
        "frame" => {
            let wire: PushFrameWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session || wire.frame.device_id.is_empty() {
                return None;
            }
            Some(DevicePushEvent::Frame(wire.frame))
        }
        "act" => {
            let wire: PushActWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session || wire.device_id.is_empty() {
                return None;
            }
            let at = wire.at.and_then(|pt| validate_tap(pt.x, pt.y));
            Some(DevicePushEvent::Act {
                device_id: wire.device_id,
                at,
            })
        }
        "recording" => {
            let wire: PushRecordingWire = serde_json::from_value(value).ok()?;
            if wire.session != expected_session {
                return None;
            }
            Some(DevicePushEvent::Recording(wire.recording))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponseError {
    Malformed,
    ActionMismatch,
    SessionMismatch,
    StaleRevision,
    UnexpectedFrame,
    FrameDeviceMismatch,
}

pub(crate) fn parse_devices_response(
    value: Value,
    expected_action: DeviceAction,
    expected_session: &str,
    expected_device_id: Option<&str>,
    min_revision: Option<u64>,
) -> Result<DevicesResponse, ResponseError> {
    let resp: DevicesResponse =
        serde_json::from_value(value).map_err(|_| ResponseError::Malformed)?;
    if resp.action != expected_action {
        return Err(ResponseError::ActionMismatch);
    }
    if resp.session.is_empty() || resp.session != expected_session {
        return Err(ResponseError::SessionMismatch);
    }
    if resp.revision == 0 {
        return Err(ResponseError::StaleRevision);
    }
    if !expected_action.keeps_revision()
        && let Some(min_rev) = min_revision
        && resp.revision < min_rev
    {
        return Err(ResponseError::StaleRevision);
    }
    if resp.action != DeviceAction::Capture && resp.frame.is_some() {
        return Err(ResponseError::UnexpectedFrame);
    }
    if let Some(frame) = resp.frame.as_ref()
        && expected_device_id != Some(frame.device_id.as_str())
    {
        return Err(ResponseError::FrameDeviceMismatch);
    }
    Ok(resp)
}

pub(crate) fn holder_status_label(status: &str, t: Theme) -> &'static str {
    match status {
        "starting" => t.tr("Starting", "启动中"),
        "auth_required" => t.tr("Sign in", "需登录"),
        "ready" => t.tr("Idle", "空闲"),
        "running" => t.tr("Running", "运行中"),
        "awaiting_permission" => t.tr("Waiting", "等待确认"),
        "failed" => t.tr("Failed", "出错"),
        "closed" => t.tr("Closed", "已结束"),
        "archived" => t.tr("Archived", "已归档"),
        "external" => t.tr("External", "外部连接"),
        _ => t.tr("In use", "占用中"),
    }
}

pub(crate) fn problem_link(code: &str, t: Theme) -> Option<(&'static str, &'static str)> {
    match code {
        "xcode-missing" => Some((
            t.tr("Get Xcode on the App Store", "在 App Store 获取 Xcode"),
            "https://apps.apple.com/app/xcode/id497799835",
        )),
        "android-sdk-missing" => Some((
            t.tr("Get Android Studio", "获取 Android Studio"),
            "https://developer.android.com/studio",
        )),
        "developer-mode-off" => Some((
            t.tr("Apple’s steps", "Apple 的步骤"),
            "https://developer.apple.com/documentation/xcode/enabling-developer-mode-on-a-device",
        )),
        "usb-debugging-unauthorized" => Some((
            t.tr("Android’s steps", "Android 的步骤"),
            "https://developer.android.com/studio/debug/dev-options",
        )),
        _ => None,
    }
}

pub(crate) fn problem_label(code: &str, t: Theme) -> &'static str {
    match code {
        "xcode-missing" => t.tr("Xcode", "Xcode"),
        "apple-silicon-required" => t.tr("Apple silicon", "Apple 芯片"),
        "android-sdk-missing" => t.tr("Android SDK", "Android SDK"),
        "usb-required" => t.tr("USB cable", "数据线连接"),
        "not-paired" => t.tr("Trust this computer", "信任这台电脑"),
        "developer-mode-off" => t.tr("Developer Mode", "开发者模式"),
        "ddi-not-mounted" => t.tr("Developer disk image", "开发者磁盘映像"),
        "ios-27-for-input" => t.tr("iOS touch input", "iOS 触控输入"),
        "runner-unsigned" => t.tr("Sign the runner", "给自动化应用签名"),
        "runner-untrusted" => t.tr("Trust the developer", "信任开发者"),
        "ui-automation-off" => t.tr("Enable UI Automation", "开启 UI 自动化"),
        "usb-debugging-unauthorized" => t.tr("USB debugging", "USB 调试"),
        "offline" => t.tr("Connection offline", "设备离线"),
        _ => t.tr("Environment requirement", "环境要求"),
    }
}

pub(crate) fn problem_detail(code: &str, t: Theme) -> &'static str {
    match code {
        "xcode-missing" => t.tr(
            "Install Xcode from the App Store to use iOS simulators and iPhones.",
            "从 App Store 安装 Xcode，才能使用 iOS 模拟器和 iPhone。",
        ),
        "apple-silicon-required" => t.tr(
            "Simulator capture requires a Mac with Apple silicon; agents can still use the simulator.",
            "模拟器画面需要 Apple 芯片 Mac；智能体仍可操作模拟器。",
        ),
        "android-sdk-missing" => t.tr(
            "Install the Android SDK (Android Studio or its command-line tools) for emulators and Android phones.",
            "安装 Android SDK（Android Studio 或命令行工具），才能使用 Android 模拟器和手机。",
        ),
        "developer-mode-off" => t.tr(
            "Turn on Developer Mode on the device: Settings > Privacy & Security > Developer Mode.",
            "在设备上打开开发者模式：设置 › 隐私与安全性 › 开发者模式。",
        ),
        "not-paired" => t.tr(
            "Unlock the device and tap Trust on the prompt about this computer.",
            "解锁设备，在关于这台电脑的提示上点“信任”。",
        ),
        "ddi-not-mounted" => t.tr(
            "Kettu mounts the developer disk image while the device is unlocked; keep it unlocked.",
            "设备解锁时 Kettu 会挂载开发者磁盘映像，请保持解锁。",
        ),
        "usb-required" => t.tr(
            "Connect the device with a USB cable to see and control its screen.",
            "用数据线连接设备，才能查看屏幕并进行操作。",
        ),
        "ios-27-for-input" => t.tr(
            "Touch input from here requires iOS 27; on older versions only agents can operate the device.",
            "在此直接点按需要 iOS 27；更早版本仅支持智能体操作。",
        ),
        "runner-unsigned" => t.tr(
            "Sign in to Xcode with your Apple ID so Kettu can sign the automation app.",
            "在 Xcode 中登录 Apple ID，Kettu 才能为自动化应用签名。",
        ),
        "runner-untrusted" => t.tr(
            "On the device, trust the developer in Settings > General > VPN & Device Management.",
            "在设备的 设置 › 通用 › VPN 与设备管理 中信任开发者。",
        ),
        "ui-automation-off" => t.tr(
            "On the device, turn on Settings > Developer > Enable UI Automation.",
            "在设备上打开 设置 › 开发者 › Enable UI Automation。",
        ),
        "usb-debugging-unauthorized" => t.tr(
            "Unlock the phone and allow USB debugging for this computer.",
            "解锁手机，在“允许 USB 调试吗？”提示上点击“允许”。",
        ),
        "offline" => t.tr(
            "The phone is offline. Reconnect its cable and refresh.",
            "手机离线了，请重新插拔数据线后再刷新。",
        ),
        _ => t.tr(
            "A required local SDK, helper, or device permission is not ready. Check your setup and refresh.",
            "所需的本机 SDK、助手程序或设备权限尚未就绪，请检查配置后刷新。",
        ),
    }
}

/// Maps safe `PreviewError` codes to localized copy without exposing raw host exceptions.
pub(crate) fn safe_error_message(code: &str, t: Theme) -> &'static str {
    match code {
        "session_not_started" => t.tr(
            "Devices belong to a started session. Send a message first.",
            "设备属于已开始的会话，请先发送一条消息。",
        ),
        "session_closed" => t.tr(
            "This session is closed and can no longer access local devices.",
            "当前会话已关闭，无法继续访问本机设备。",
        ),
        "session_busy" => t.tr(
            "Another device request is still running or the device limit was reached.",
            "另一项设备操作正在执行，或已达到会话设备数量上限。",
        ),
        "conflict" => t.tr(
            "Device state changed before your action completed. Refresh and try again.",
            "操作完成前设备状态已变化，请刷新后再试。",
        ),
        "not_found" => t.tr(
            "That device is no longer available. Refresh the device list.",
            "该设备已不可用或已断开，请刷新设备列表。",
        ),
        "operation_restricted" => t.tr(
            "This device is held by another session or restricted by current permissions.",
            "该设备正被其他会话占用，或当前权限不允许此操作。",
        ),
        "auth_required" => t.tr(
            "Device authorization is required before continuing. Check the device and refresh.",
            "继续前需要在设备上完成授权，请检查设备提示后刷新。",
        ),
        "agent_unavailable" | "unsupported_op" => t.tr(
            "This device action is unavailable on this computer or device.",
            "此电脑或设备暂不支持该操作。",
        ),
        "invalid_request" | "unexpected_field" | "empty_text" | "missing_text"
        | "text_too_long" => t.tr(
            "The device request could not be validated. Refresh and try again.",
            "设备请求校验未通过，请刷新后重试。",
        ),
        "invalid_frame" | "invalid_response" => t.tr(
            "Received an invalid or oversized frame. Reconnect to try again.",
            "收到无效或超限的画面数据，请重新连接。",
        ),
        "disconnected" => t.tr(
            "Local host service disconnected. Reconnect and refresh.",
            "本机服务已断开，请重新连接后再刷新。",
        ),
        _ => t.tr(
            "Could not complete the device request. Refresh and try again.",
            "无法完成设备请求，请刷新后重试。",
        ),
    }
}
