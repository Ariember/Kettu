//! Wire protocol types, strict request builders, response validation, and
//! localized error/problem copy for the local `devices` desktop service.
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ui::Theme;

pub(crate) const MAX_TEXT_INPUT_CHARS: usize = 512;
pub(crate) const MAX_TEXT_INPUT_BYTES: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeviceAction {
    List,
    Open,
    Close,
    TakeOver,
    HandBack,
    Capture,
    Input,
}

impl DeviceAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Open => "open",
            Self::Close => "close",
            Self::TakeOver => "takeOver",
            Self::HandBack => "handBack",
            Self::Capture => "capture",
            Self::Input => "input",
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceButton {
    Back,
    Home,
    Recents,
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
                Self::VolumeDown,
                Self::VolumeUp,
                Self::Rotate,
            ],
            DevicePlatform::Ios => &[Self::Home, Self::VolumeDown, Self::VolumeUp, Self::Rotate],
        }
    }

    pub(crate) fn wire_name(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Home => "home",
            Self::Recents => "recents",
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
            Self::VolumeDown => t.tr("Vol -", "音量减"),
            Self::VolumeUp => t.tr("Vol +", "音量加"),
            Self::Rotate => t.tr("Rotate", "旋转"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DeviceInputPayload {
    Tap { x: f64, y: f64 },
    Button(DeviceButton),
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

pub(crate) fn build_confirmed_request(
    action: DeviceAction,
    device_id: &str,
    revision: u64,
) -> Value {
    debug_assert!(matches!(
        action,
        DeviceAction::Open | DeviceAction::Close | DeviceAction::TakeOver | DeviceAction::HandBack
    ));
    json!({
        "action": action.as_str(),
        "deviceId": device_id,
        "revision": revision,
        "confirmed": true,
    })
}

pub(crate) fn build_capture_request(device_id: &str, revision: u64) -> Value {
    json!({
        "action": "capture",
        "deviceId": device_id,
        "revision": revision,
    })
}

pub(crate) fn build_input_request(
    device_id: &str,
    revision: u64,
    input: &DeviceInputPayload,
) -> Option<Value> {
    let payload = match input {
        DeviceInputPayload::Tap { x, y } => {
            let (cx, cy) = validate_tap(*x, *y)?;
            json!({ "type": "tap", "x": cx, "y": cy })
        }
        DeviceInputPayload::Button(button) => {
            json!({ "type": "button", "button": button.wire_name() })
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
    pub(crate) input: bool,
    pub(crate) control: DeviceControl,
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
pub(crate) struct RawDeviceFrame {
    pub(crate) device_id: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) png: String,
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
    if let Some(min_rev) = min_revision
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
            "Another device request is still running. Please wait and try again.",
            "另一项设备操作仍在执行中，请稍后再试。",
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
            "Local mobile device support is unavailable on this computer.",
            "此电脑暂不可用本机移动设备功能。",
        ),
        "invalid_request" | "unexpected_field" | "empty_text" | "missing_text"
        | "text_too_long" => t.tr(
            "The device request could not be validated. Refresh and try again.",
            "设备请求校验未通过，请刷新后重试。",
        ),
        "invalid_frame" | "invalid_response" => t.tr(
            "Received an invalid or oversized screenshot. Refresh to capture again.",
            "收到无效或超限的截图数据，请重新获取截图。",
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
