//! Wire request parsing, snapshot projection, and settings route extraction
//! matching `native/desktop/preview/live-sharing.ts`, `live-native.ts`, and
//! `native/desktop/src/sharing_live.rs`.

use serde::Serialize;
use serde_json::{Map, Value};

pub(super) const INVALID_REQUEST: &str = "invalid_request";
pub(super) const UNEXPECTED_FIELD: &str = "unexpected_field";
pub(super) const INVALID_SESSION_ID: &str = "invalid_session_id";
pub(super) const OPERATION_RESTRICTED: &str = "operation_restricted";
pub(super) const CONFLICT: &str = "conflict";
pub(super) const SESSION_BUSY: &str = "session_busy";
pub(super) const REQUEST_FAILED: &str = "request_failed";
pub(super) const NEEDS_HOST: &str = "needs_host";

pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(super) const MAX_CONTROLLER_CHARS: usize = 128;

const STATUS_KEYS: &[&str] = &["action"];
const INSTALL_KEYS: &[&str] = &["action", "confirmed", "revision"];
const START_KEYS: &[&str] = &["action", "confirmed", "revision"];
const STOP_KEYS: &[&str] = &["action"];
const DISCONNECT_ALL_KEYS: &[&str] = &["action"];

/// Validated `service = "sharing"` wire request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ParsedRequest {
    Status,
    Install { revision: u64 },
    Start { revision: u64 },
    Stop,
    DisconnectAll,
}

/// Active viewer control mode reported in `WireSharingSnapshot`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SharingMode {
    View,
    Control,
}

/// Local desktop sharing lifecycle phase matching `WireSharingState` and `SharingPhase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SharingPhase {
    Off,
    Installing,
    Starting,
    Ready,
    Sharing,
    Failed,
}

/// Machine-readable reason codes matching `WireSharingReason` and `sharing_live.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SharingReason {
    Unsupported,
    NotInstalled,
    NotListening,
    Offline,
    PermissionsRequired,
    VersionMismatch,
    SignatureInvalid,
    VerificationFailed,
    InstallFailed,
    DownloadFailed,
}

/// Component integrity/trust failure reason discovered on disk or during verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComponentFailureReason {
    SignatureInvalid,
    VerificationFailed,
    VersionMismatch,
}

impl From<ComponentFailureReason> for SharingReason {
    fn from(value: ComponentFailureReason) -> Self {
        match value {
            ComponentFailureReason::SignatureInvalid => Self::SignatureInvalid,
            ComponentFailureReason::VerificationFailed => Self::VerificationFailed,
            ComponentFailureReason::VersionMismatch => Self::VersionMismatch,
        }
    }
}

/// Revision-free snapshot body used for change detection before emitting pushes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SnapshotBody {
    pub(super) supported: bool,
    pub(super) listening: bool,
    pub(super) installed: bool,
    pub(super) enabled: bool,
    pub(super) permissions_ready: bool,
    pub(super) viewer_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) controller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mode: Option<SharingMode>,
    pub(super) state: SharingPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) progress: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<SharingReason>,
}

/// Full wire payload returned for `service = "sharing"` replies and `token = 0` pushes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireSharingSnapshot {
    pub(super) revision: u64,
    #[serde(flatten)]
    pub(super) body: SnapshotBody,
}

impl WireSharingSnapshot {
    pub(super) fn to_value(&self) -> Result<Value, &'static str> {
        serde_json::to_value(self).map_err(|_| REQUEST_FAILED)
    }
}

/// Download source preference derived from `settings.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadSource {
    Auto,
    Github,
}

/// Download routing options mirroring `DownloadRouteOptions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRoute {
    pub download_source: DownloadSource,
    pub cloud_enabled: bool,
}

impl Default for DownloadRoute {
    fn default() -> Self {
        Self {
            download_source: DownloadSource::Auto,
            cloud_enabled: true,
        }
    }
}

impl DownloadRoute {
    pub(super) fn from_raw_settings(raw: &Value) -> Self {
        let download_source = match raw.pointer("/updates/source").and_then(Value::as_str) {
            Some("github") => DownloadSource::Github,
            _ => DownloadSource::Auto,
        };
        let cloud_enabled = raw
            .pointer("/cloud/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Self {
            download_source,
            cloud_enabled,
        }
    }

    pub(super) fn github_only(&self) -> bool {
        self.download_source == DownloadSource::Github || !self.cloud_enabled
    }
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn require_confirmed(obj: &Map<String, Value>) -> Result<(), &'static str> {
    match obj.get("confirmed") {
        Some(Value::Bool(true)) => Ok(()),
        _ => Err(INVALID_REQUEST),
    }
}

fn require_positive_safe_int(value: Option<&Value>) -> Result<u64, &'static str> {
    let Some(val) = value else {
        return Err(INVALID_REQUEST);
    };
    if let Some(n) = val.as_u64()
        && n >= 1
        && n <= MAX_SAFE_INTEGER
    {
        return Ok(n);
    }
    Err(INVALID_REQUEST)
}

/// Validates and parses an incoming `service = "sharing"` request body.
pub(super) fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err(INVALID_REQUEST);
    };
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err(INVALID_REQUEST);
    };
    match action {
        "status" => {
            check_allowed_keys(obj, STATUS_KEYS)?;
            Ok(ParsedRequest::Status)
        }
        "install" => {
            check_allowed_keys(obj, INSTALL_KEYS)?;
            require_confirmed(obj)?;
            let revision = require_positive_safe_int(obj.get("revision"))?;
            Ok(ParsedRequest::Install { revision })
        }
        "start" => {
            check_allowed_keys(obj, START_KEYS)?;
            require_confirmed(obj)?;
            let revision = require_positive_safe_int(obj.get("revision"))?;
            Ok(ParsedRequest::Start { revision })
        }
        "stop" => {
            check_allowed_keys(obj, STOP_KEYS)?;
            Ok(ParsedRequest::Stop)
        }
        "disconnectAll" => {
            check_allowed_keys(obj, DISCONNECT_ALL_KEYS)?;
            Ok(ParsedRequest::DisconnectAll)
        }
        _ => Err(INVALID_REQUEST),
    }
}

/// Sanitizes an untrusted device/controller label for wire display, stripping control
/// characters, collapsing whitespace, and capping length to `max_chars` Unicode scalars.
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
    let capped: String = trimmed.chars().take(max_chars).collect();
    Some(capped)
}

/// Returns whether local desktop sharing is supported on `(platform, arch)`.
pub(super) fn is_remote_desktop_platform_supported(platform: &str, arch: &str) -> bool {
    matches!(platform, "darwin" | "win32") && matches!(arch, "arm64" | "x64")
}

/// Returns the expected executable filename for `sh.kettu.remote-desktop`.
pub(super) fn expected_remote_desktop_binary_name(platform: &str) -> &'static str {
    if platform == "win32" {
        "kettu-remote-desktop.exe"
    } else {
        "kettu-remote-desktop"
    }
}

/// Maps Rust `std::env::consts::OS` to the Node/manifest platform tag.
pub(super) fn current_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        "linux" => "linux",
        other => other,
    }
}

/// Maps Rust `std::env::consts::ARCH` to the Node/manifest architecture tag.
pub(super) fn current_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}
