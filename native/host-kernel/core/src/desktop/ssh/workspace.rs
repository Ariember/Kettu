//! Generation-pinned client remote workspace lifecycle over an authorized
//! [`super::hub::HubRequestChannel`].
//!
//! Grounded directly in:
//! - `native/desktop/preview/live-remote-workspace.ts` (`RemoteWorkspaceService`)
//! - `native/desktop/preview/live-client.ts` (`LiveClient`, `isRemoteHostMethodAllowed`)
//! - `native/desktop/preview/live-protocol.ts` (`ALLOWED_REMOTE_SERVICES`, `parseLiveRequest`)
//! - `native/desktop/src/host/remote/protocol.rs` (GPUI `RemoteReply` / `RemotePush` wire)
//! - `src/remote-host/server.ts` & `src/shared/remote/allow-list.ts` (`forbiddenToDevices`)
//!
//! Main/broker owns the `SshHostHub` registry, connections, and generations, and calls into
//! [`Workspaces`] passing an authorized [`HubRequestChannel`], trusted [`WorkspaceCapabilities`],
//! and validated desktop requests. This module never touches local disk, never spawns processes,
//! never falls back to local host state, never exposes credentials or uncontracted paths, and
//! never performs arbitrary RPC pass-through.

pub mod dispatch;
mod files;
mod mentions;
mod message;
#[cfg(test)]
mod parity_tests;
mod permissions;
mod requests;
mod thread;
pub mod uploads;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id, sort_agent_ids};
use crate::transport::session::{HOST_FS_FEATURE, LOAD_FEATURE, PortErrorCode, Welcome};

use super::hub::{
    ALLOWED_REMOTE_TERMINAL_METHODS, HubError, HubEvent, HubRequestChannel, HubSnapshot, HubState,
    RpcResponse,
};
use super::vault::{generate_uuid_v4, json_i64_opt, sanitize_diagnostic_text, utf16_len};
use message::{
    build_user_content, parse_create_worktree, parse_live_message, release_remote_attachments,
    stage_remote_attachments,
};
use requests::RequestPagesState;
use thread::{PatchApplyResult, RemoteThreadReplica, parse_choose_note};

const INVALID_REQUEST: &str = "invalid_request";
const UNEXPECTED_FIELD: &str = "unexpected_field";
const UNSUPPORTED_OP: &str = "unsupported_op";
const UNSUPPORTED_VERSION: &str = "unsupported_version";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const TEXT_TOO_LONG: &str = "text_too_long";
const CONFLICT: &str = "conflict";
const NOT_FOUND: &str = "not_found";
const SESSION_CLOSED: &str = "session_closed";
const SESSION_NOT_STARTED: &str = "session_not_started";
const INVALID_SESSION_ID: &str = "invalid_session_id";
const INVALID_TOKEN: &str = "invalid_token";
const INVALID_PATH: &str = "invalid_path";
const PROJECT_UNAVAILABLE: &str = "project_unavailable";
const AGENT_UNAVAILABLE: &str = "agent_unavailable";
const HOST_START_FAILED: &str = "host_start_failed";
const CLEANUP_FAILED: &str = "cleanup_failed";
const REQUEST_FAILED: &str = "request_failed";

pub const MAX_REQUEST_BYTES: usize = 7 * 1024 * 1024;
pub const MAX_ID_CHARS: usize = 128;
pub const MAX_ENTRY_ID_CHARS: usize = 256;
pub const MAX_LABEL_CHARS: usize = 128;
pub const MAX_PATH_CHARS: usize = 32_768;
pub const MAX_SAFE_GENERATION: u64 = 9_007_199_254_740_991;
pub const MAX_PROMPT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_SEARCH_QUERY_CHARS: usize = 512;
pub const MAX_BROWSE_ROOTS: usize = 32;
pub const MAX_BROWSE_DIRS: usize = 200;
pub const MAX_PROJECTS: usize = 4_096;
pub const MAX_SESSIONS: usize = 20_000;
pub const MAX_AGENTS: usize = 256;
pub const MAX_TERMINAL_DATA_CHARS: usize = 256 * 1024;
pub const MAX_TERMINAL_REPLAY_CHARS: usize = 512 * 1024;
pub const MAX_TERMINAL_INPUT_BYTES: usize = 64 * 1024;
pub const MAX_TERMINAL_RESTARTED_IDS: usize = 128;
pub const DEFAULT_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Operations permitted to cross the remote workspace pipe (`live-remote-workspace.ts`).
pub const ALLOWED_REMOTE_OPS: &[&str] = &[
    "visibility",
    "addproject",
    "checkagent",
    "open",
    "detach",
    "retry",
    "create",
    "prompt",
    "choose",
    "cancel",
    "page",
    "queue",
    "unqueue",
    "sendnow",
    "resume",
    "context",
    "requests",
    "threadmedia",
    "sideask",
    "sidestop",
    "sideunqueue",
    "sideclear",
    "service",
];

/// Host-backed services allowed in a remote workspace (`live-protocol.ts`).
pub const ALLOWED_REMOTE_SERVICES: &[&str] = &[
    "access",
    "admin",
    "artifacts",
    "attachments",
    "board",
    "bots",
    "commands",
    "computer",
    "files",
    "git",
    "handoff",
    "inbox",
    "insights",
    "market",
    "memory",
    "migration",
    "options",
    "projects",
    "providerBridge",
    "providers",
    "queueundo",
    "recovery",
    "reminders",
    "review",
    "rewind",
    "roles",
    "routines",
    "search",
    "sessions",
    "sideagents",
    "tasks",
    "terminal",
    "turnundo",
    "usage",
    "workflows",
    "worktrees",
];

/// Desktop-local services strictly excluded from remote workspaces (`live-protocol.ts`).
pub const DESKTOP_LOCAL_SERVICES: &[&str] = &[
    "settings",
    "account",
    "hosts",
    "hosting",
    "tunnels",
    "remote",
    "rd",
    "ssh",
    "sharing",
    "devices",
    "linkpreview",
    "drafts",
];

/// Methods reserved for remote-host-to-device requests; clients may never invoke them.
pub const REMOTE_HOST_ONLY_METHODS: &[&str] =
    &["media.authorize", "artifacts.content", "artifacts.runtime"];

/// Main-process-only methods forbidden to connected devices (`src/shared/remote/allow-list.ts`).
pub const MAIN_ONLY_METHODS: &[&str] = &["media.open"];

/// Ordinary host RPCs allowed during bounded workspace teardown (`live-remote-workspace.ts`).
pub const CLEANUP_UNWATCH_METHODS: &[&str] = &[
    "sessions.unwatch",
    "files.unwatch",
    "git.unwatch",
    "host.load.unwatch",
];

/// Terminal RPCs allowed during bounded workspace teardown (never `terminals.kill`).
pub const TERMINAL_CLEANUP_METHODS: &[&str] = &["terminals.detach"];

const ALLOWED_ROOT_KINDS: &[&str] = &["home", "desktop", "downloads", "documents", "drive", "root"];

const LINUX_DISTROS: &[&str] = &[
    "alpine",
    "almalinux",
    "arch",
    "bazzite",
    "cachyos",
    "centos",
    "debian",
    "deepin",
    "elementary",
    "endeavouros",
    "fedora",
    "garuda",
    "gentoo",
    "kali",
    "kubuntu",
    "lubuntu",
    "mageia",
    "manjaro",
    "mint",
    "nixos",
    "nobara",
    "opensuse",
    "pop!_os",
    "raspbian",
    "rhel",
    "rocky",
    "slackware",
    "solus",
    "steamos",
    "suse",
    "ubuntu",
    "void",
    "xubuntu",
    "zorin",
];

const OPEN_KEYS: &[&str] = &["action", "hostId", "generation"];
const SEND_KEYS: &[&str] = &["action", "workspaceId", "generation", "request"];
const CLOSE_KEYS: &[&str] = &["action", "workspaceId", "generation"];
const LOAD_KEYS: &[&str] = &["action", "workspaceId", "generation"];

/// Mirrors `forbiddenToDevices` in `src/shared/remote/allow-list.ts`.
pub fn forbidden_to_devices(method: &str, params: &Value) -> bool {
    if MAIN_ONLY_METHODS.contains(&method) {
        return true;
    }
    if matches!(method, "attachments.add" | "files.upload")
        && let Some(source) = params.get("source").and_then(Value::as_object)
        && source.contains_key("grantId")
    {
        return true;
    }
    false
}

/// Mirrors `isRemoteHostMethodAllowed` in `live-client.ts` plus `RemoteHostPort`'s rule that
/// `terminals.*` must go exclusively through `terminal_request`.
pub fn is_remote_host_method_allowed(method: &str, params: &Value) -> bool {
    !method.is_empty()
        && !method.starts_with("terminals.")
        && !forbidden_to_devices(method, params)
        && !REMOTE_HOST_ONLY_METHODS.contains(&method)
}

pub fn is_allowed_remote_op(op: &str) -> bool {
    ALLOWED_REMOTE_OPS.contains(&op)
}

pub fn is_allowed_remote_service(service: &str) -> bool {
    ALLOWED_REMOTE_SERVICES.contains(&service)
}

pub fn is_desktop_local_service(service: &str) -> bool {
    DESKTOP_LOCAL_SERVICES.contains(&service)
}

/// Trusted remote host OS platform derived solely from authenticated host metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostPlatform {
    Aix,
    Android,
    Cygwin,
    Darwin,
    Freebsd,
    Haiku,
    Linux,
    Netbsd,
    Openbsd,
    Sunos,
    Win32,
}

impl HostPlatform {
    pub const fn is_windows(self) -> bool {
        matches!(self, Self::Win32)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aix => "aix",
            Self::Android => "android",
            Self::Cygwin => "cygwin",
            Self::Darwin => "darwin",
            Self::Freebsd => "freebsd",
            Self::Haiku => "haiku",
            Self::Linux => "linux",
            Self::Netbsd => "netbsd",
            Self::Openbsd => "openbsd",
            Self::Sunos => "sunos",
            Self::Win32 => "win32",
        }
    }

    /// Mirrors `isAbsolutePath` in `src/agent-host/paths.ts`.
    pub fn is_absolute_path(self, value: &str) -> bool {
        if !self.is_windows() {
            return value.starts_with('/');
        }
        let bytes = value.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return true;
        }
        bytes.len() >= 3
            && (bytes[0] == b'\\' || bytes[0] == b'/')
            && (bytes[1] == b'\\' || bytes[1] == b'/')
            && bytes[2] != b'\\'
            && bytes[2] != b'/'
    }

    /// Validates an absolute project path for this remote host OS.
    pub fn validate_project_path<'a>(self, value: &'a str) -> Result<&'a str, &'static str> {
        if value.is_empty()
            || utf16_len(value) > MAX_PATH_CHARS
            || value.chars().any(char::is_control)
            || !self.is_absolute_path(value)
        {
            return Err(INVALID_PATH);
        }
        Ok(value)
    }

    /// Normalized comparison key matching `sameProjectPath` / `pathKey`.
    pub fn normalize_path_key(self, value: &str) -> String {
        if self.is_windows() {
            let slashed = value.replace('/', "\\");
            let trimmed = trim_windows_trailing_seps(&slashed);
            trimmed.to_ascii_lowercase()
        } else {
            let trimmed = value.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_owned()
            } else {
                trimmed.to_owned()
            }
        }
    }

    pub fn same_path(self, a: &str, b: &str) -> bool {
        self.normalize_path_key(a) == self.normalize_path_key(b)
    }
}

fn trim_windows_trailing_seps(value: &str) -> &str {
    let bytes = value.as_bytes();
    let root_len = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        3
    } else if bytes.starts_with(b"\\\\") {
        2
    } else {
        0
    };
    let mut end = value.len();
    while end > root_len && bytes[end - 1] == b'\\' {
        end -= 1;
    }
    &value[..end]
}

/// Resolves a trusted [`HostPlatform`] from authenticated `Welcome` / `HubSnapshot` platform text.
///
/// Mirrors `resolveTrustedHostPlatform` in `live-remote-workspace.ts` and fails closed with
/// `Err("host_start_failed")` if empty or unrecognized.
pub fn resolve_trusted_host_platform(raw_platform: &str) -> Result<HostPlatform, &'static str> {
    let trimmed = raw_platform.trim();
    if trimmed.is_empty() {
        return Err(HOST_START_FAILED);
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "aix" => return Ok(HostPlatform::Aix),
        "android" => return Ok(HostPlatform::Android),
        "cygwin" => return Ok(HostPlatform::Cygwin),
        "darwin" => return Ok(HostPlatform::Darwin),
        "freebsd" => return Ok(HostPlatform::Freebsd),
        "haiku" => return Ok(HostPlatform::Haiku),
        "linux" => return Ok(HostPlatform::Linux),
        "netbsd" => return Ok(HostPlatform::Netbsd),
        "openbsd" => return Ok(HostPlatform::Openbsd),
        "sunos" => return Ok(HostPlatform::Sunos),
        "win32" => return Ok(HostPlatform::Win32),
        _ => {}
    }

    let head = lower.split_whitespace().next().unwrap_or("");
    if matches!(head, "win32" | "windows") || lower.starts_with("win") {
        return Ok(HostPlatform::Win32);
    }
    if matches!(head, "darwin" | "macos" | "ios" | "ipados" | "mac")
        || lower.contains("darwin")
        || lower.contains("mac")
    {
        return Ok(HostPlatform::Darwin);
    }
    if head == "android" || lower.contains("android") {
        return Ok(HostPlatform::Android);
    }
    if lower.contains("freebsd") {
        return Ok(HostPlatform::Freebsd);
    }
    if lower.contains("openbsd") {
        return Ok(HostPlatform::Openbsd);
    }
    if lower.contains("netbsd") {
        return Ok(HostPlatform::Netbsd);
    }
    if matches!(head, "linux" | "chromeos" | "cros")
        || LINUX_DISTROS.contains(&head)
        || lower.contains("linux")
    {
        return Ok(HostPlatform::Linux);
    }

    Err(HOST_START_FAILED)
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Strips control/BiDi characters, scrubs credential patterns, collapses whitespace, and caps
/// length to [`MAX_LABEL_CHARS`], falling back to `fallback` when empty.
pub fn sanitize_host_text(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || is_bidi_control(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let scrubbed = sanitize_diagnostic_text(&collapsed).unwrap_or_default();
    let bounded: String = scrubbed.chars().take(MAX_LABEL_CHARS).collect();
    if bounded.is_empty() {
        fallback.chars().take(MAX_LABEL_CHARS).collect()
    } else {
        bounded
    }
}

/// Sanitized host metadata projected onto `open` replies and `host` push notifications.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeRemoteHostMeta {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

impl SafeRemoteHostMeta {
    pub fn sanitized(
        id: &str,
        name: &str,
        platform: &str,
        version: &str,
        via: Option<&str>,
    ) -> Self {
        let clean_via = via
            .map(|v| sanitize_host_text(v, ""))
            .filter(|v| !v.is_empty());
        Self {
            id: id.to_owned(),
            name: sanitize_host_text(name, id),
            platform: sanitize_host_text(platform, ""),
            version: sanitize_host_text(version, ""),
            via: clean_via,
        }
    }
}

/// Authenticated remote host capabilities derived from [`HubSnapshot`] / [`Welcome`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCapabilities {
    pub host_id: String,
    pub host_name: String,
    pub raw_platform: String,
    pub host_version: String,
    pub via: Option<String>,
    pub terminal_allowed: bool,
    pub supports_load: bool,
    pub supports_host_fs: bool,
    pub supports_data_lane: bool,
    pub features: Vec<String>,
}

impl WorkspaceCapabilities {
    /// Builds trusted capabilities from an online [`HubSnapshot`].
    pub fn from_hub_snapshot(
        snapshot: &HubSnapshot,
        via: Option<&str>,
    ) -> Result<Self, &'static str> {
        if snapshot.state != HubState::Online {
            return Err(NOT_FOUND);
        }
        let host_id = snapshot.host_id.as_deref().ok_or(NOT_FOUND)?;
        parse_workspace_identifier_str(host_id)?;
        let welcome: &Welcome = snapshot.welcome.as_ref().ok_or(HOST_START_FAILED)?;
        // Validate platform up front without mutating state.
        let _ = resolve_trusted_host_platform(&welcome.host.platform)?;
        Ok(Self {
            host_id: host_id.to_owned(),
            host_name: welcome.host.name.clone(),
            raw_platform: welcome.host.platform.clone(),
            host_version: welcome.host.version.clone(),
            via: via.map(str::to_owned),
            terminal_allowed: snapshot.terminal_allowed,
            supports_load: welcome.has_feature(LOAD_FEATURE),
            supports_host_fs: welcome.has_feature(HOST_FS_FEATURE),
            supports_data_lane: snapshot.supports_data_lane,
            features: welcome.features.clone(),
        })
    }
}

/// Typed wire host load snapshot matching `native/desktop/src/host/remote/protocol.rs` and
/// `src/shared/host-load.ts`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct HostLoadCpu {
    pub percent: f32,
    pub cores: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HostLoadMemory {
    pub used: u64,
    pub total: u64,
    pub state: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HostLoadDisk {
    pub name: String,
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostLoadIo {
    pub read_per_second: u64,
    pub write_per_second: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostLoadNetwork {
    pub receive_per_second: u64,
    pub send_per_second: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostLoadBattery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f32>,
    pub charging: bool,
    pub on_battery: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes_left: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostLoadPower {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_watts: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_watts: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_watts: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_state: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct HostLoad {
    pub at: i64,
    pub cpu: HostLoadCpu,
    pub memory: HostLoadMemory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<HostLoadDisk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io: Option<HostLoadIo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<HostLoadNetwork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<HostLoadBattery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<HostLoadPower>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<bool>,
}

/// Validates and projects an untrusted `HostLoad` wire object.
pub fn validate_host_load(raw: &Value) -> Option<HostLoad> {
    let obj = raw.as_object()?;
    let at = json_i64_opt(obj.get("at"))?;
    if at < 0 {
        return None;
    }

    let cpu_obj = obj.get("cpu")?.as_object()?;
    let percent = parse_finite_f32(cpu_obj.get("percent")?)?;
    if !(0.0..=100.0).contains(&percent) {
        return None;
    }
    let cores = u32::try_from(json_i64_opt(cpu_obj.get("cores"))?).ok()?;

    let mem_obj = obj.get("memory")?.as_object()?;
    let used = json_u64_opt(mem_obj.get("used"))?;
    let total = json_u64_opt(mem_obj.get("total"))?;
    let state = mem_obj.get("state")?.as_str()?;
    if !matches!(
        state,
        "plenty" | "tight" | "critical" | "unknown" | "normal"
    ) {
        return None;
    }

    let disk = match obj.get("disk") {
        None | Some(Value::Null) => None,
        Some(val) => {
            let d = val.as_object()?;
            let name = d.get("name")?.as_str()?;
            if name.is_empty()
                || utf16_len(name) > MAX_LABEL_CHARS
                || name.chars().any(char::is_control)
            {
                return None;
            }
            Some(HostLoadDisk {
                name: sanitize_host_text(name, ""),
                free: json_u64_opt(d.get("free"))?,
                total: json_u64_opt(d.get("total"))?,
            })
        }
    };

    let io = match obj.get("io") {
        None | Some(Value::Null) => None,
        Some(val) => {
            let o = val.as_object()?;
            Some(HostLoadIo {
                read_per_second: json_u64_opt(o.get("readPerSecond"))?,
                write_per_second: json_u64_opt(o.get("writePerSecond"))?,
            })
        }
    };

    let network = match obj.get("network") {
        None | Some(Value::Null) => None,
        Some(val) => {
            let o = val.as_object()?;
            Some(HostLoadNetwork {
                receive_per_second: json_u64_opt(o.get("receivePerSecond"))?,
                send_per_second: json_u64_opt(o.get("sendPerSecond"))?,
            })
        }
    };

    let battery = match obj.get("battery") {
        None | Some(Value::Null) => None,
        Some(val) => {
            let b = val.as_object()?;
            let pct = match b.get("percent") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let p = parse_finite_f32(v)?;
                    if !(0.0..=100.0).contains(&p) {
                        return None;
                    }
                    Some(p)
                }
            };
            let minutes_left = match b.get("minutesLeft") {
                None | Some(Value::Null) => None,
                Some(v) => Some(u32::try_from(json_i64_opt(Some(v))?).ok()?),
            };
            Some(HostLoadBattery {
                percent: pct,
                charging: b.get("charging")?.as_bool()?,
                on_battery: b.get("onBattery")?.as_bool()?,
                minutes_left,
            })
        }
    };

    let power = match obj.get("power") {
        None | Some(Value::Null) => None,
        Some(val) => parse_host_power_load(val)?,
    };

    let container = match obj.get("container") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => return None,
    };

    Some(HostLoad {
        at,
        cpu: HostLoadCpu { percent, cores },
        memory: HostLoadMemory {
            used,
            total,
            state: state.to_owned(),
        },
        disk,
        io,
        network,
        battery,
        power,
        container,
    })
}

fn parse_host_power_load(raw: &Value) -> Option<Option<HostLoadPower>> {
    let obj = raw.as_object()?;
    let parse_watts = |key: &str| -> Option<Option<f32>> {
        match obj.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(v) => {
                let w = parse_finite_f32(v)?;
                if w < 0.0 {
                    return None;
                }
                Some(Some(if w == 0.0 { 0.0 } else { w }))
            }
        }
    };
    let system_watts = parse_watts("systemWatts")?;
    let cpu_watts = parse_watts("cpuWatts")?;
    let battery_watts = parse_watts("batteryWatts")?;
    if system_watts.is_none() && cpu_watts.is_none() && battery_watts.is_none() {
        return Some(None);
    }
    let battery_state = match obj.get("batteryState") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if matches!(s.as_str(), "charging" | "discharging" | "idle") => {
            battery_watts.map(|_| s.clone())
        }
        Some(_) => return None,
    };
    Some(Some(HostLoadPower {
        system_watts,
        cpu_watts,
        battery_watts,
        battery_state,
    }))
}

fn parse_finite_f32(v: &Value) -> Option<f32> {
    let f = v.as_f64()?;
    if !f.is_finite() {
        return None;
    }
    let out = f as f32;
    out.is_finite().then_some(out)
}

/// Generation-pinned RPC capability passed by Main/broker to a remote [`Workspace`].
///
/// Implemented directly for [`HubRequestChannel`].
pub trait WorkspaceRpcChannel: Send + Sync {
    fn host_id(&self) -> &str;
    fn generation(&self) -> u64;
    fn is_active(&self) -> bool;
    fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, HubError>;
    fn media(&self, params: Value) -> Result<RpcResponse, HubError> {
        self.request("media.read", params, None)
            .map(RpcResponse::Json)
    }
    fn upload(&self, _method: &str, _params: Value, _bytes: Vec<u8>) -> Result<Value, HubError> {
        Err(HubError::OperationRestricted("upload_unsupported"))
    }
    fn notify(&self, method: &str, params: Value) -> Result<(), HubError>;
    fn terminal_request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, HubError>;
}

impl WorkspaceRpcChannel for HubRequestChannel {
    fn host_id(&self) -> &str {
        HubRequestChannel::host_id(self)
    }

    fn generation(&self) -> u64 {
        HubRequestChannel::generation(self)
    }

    fn is_active(&self) -> bool {
        HubRequestChannel::is_active(self)
    }

    fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, HubError> {
        self.request_json(method, params, timeout)
    }

    fn media(&self, params: Value) -> Result<RpcResponse, HubError> {
        HubRequestChannel::request(self, "media.read", params, None)
    }

    fn upload(&self, method: &str, params: Value, bytes: Vec<u8>) -> Result<Value, HubError> {
        HubRequestChannel::upload(self, method, params, bytes)
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), HubError> {
        HubRequestChannel::notify(self, method, params)
    }

    fn terminal_request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, HubError> {
        HubRequestChannel::terminal_request(self, method, params, timeout)
    }
}

/// Validated notification emitted on the GPUI `remote` service push stream (`RemotePush`).
#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceNotification {
    Frame {
        workspace_id: String,
        generation: u64,
        frame: Value,
    },
    Closed {
        workspace_id: String,
        generation: u64,
        reason: String,
    },
    Resync {
        workspace_id: String,
        generation: u64,
        reason: String,
    },
    Host {
        workspace_id: String,
        generation: u64,
        host: SafeRemoteHostMeta,
    },
    HostLoad {
        workspace_id: String,
        generation: u64,
        load: HostLoad,
    },
}

impl WorkspaceNotification {
    /// Serializes this notification to the exact `RemotePush` JSON expected by GPUI.
    pub fn to_wire_value(&self) -> Value {
        match self {
            Self::Frame {
                workspace_id,
                generation,
                frame,
            } => json!({
                "event": "frame",
                "workspaceId": workspace_id,
                "generation": generation,
                "frame": frame,
            }),
            Self::Closed {
                workspace_id,
                generation,
                reason,
            } => json!({
                "event": "closed",
                "workspaceId": workspace_id,
                "generation": generation,
                "reason": reason,
            }),
            Self::Resync {
                workspace_id,
                generation,
                reason,
            } => json!({
                "event": "resync",
                "workspaceId": workspace_id,
                "generation": generation,
                "reason": reason,
            }),
            Self::Host {
                workspace_id,
                generation,
                host,
            } => json!({
                "event": "host",
                "workspaceId": workspace_id,
                "generation": generation,
                "host": host,
            }),
            Self::HostLoad {
                workspace_id,
                generation,
                load,
            } => json!({
                "event": "hostLoad",
                "workspaceId": workspace_id,
                "generation": generation,
                "load": load,
            }),
        }
    }
}

/// Lifecycle state of a single remote [`Workspace`] slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceState {
    Open,
    Closing,
    Closed,
}

/// Output of [`Workspaces::open`] / [`Workspaces::open_with_channel`].
///
/// Main must deliver `reply` to GPUI first so `Registry::confirm_open` binds `workspace_id`,
/// and then forward `notifications` (`catalog` and `agents` frames).
#[derive(Clone, Debug, PartialEq)]
pub struct OpenWorkspaceResult {
    pub workspace_id: String,
    pub generation: u64,
    pub host: SafeRemoteHostMeta,
    pub reply: Value,
    pub notifications: Vec<WorkspaceNotification>,
    pub prior_cleanup_error: Option<&'static str>,
}

impl OpenWorkspaceResult {
    pub fn notification_values(&self) -> Vec<Value> {
        self.notifications
            .iter()
            .map(WorkspaceNotification::to_wire_value)
            .collect()
    }
}

/// Output of [`Workspaces::send`].
#[derive(Clone, Debug, PartialEq)]
pub struct SendWorkspaceResult {
    pub reply: Value,
    pub notifications: Vec<WorkspaceNotification>,
}

impl SendWorkspaceResult {
    pub fn notification_values(&self) -> Vec<Value> {
        self.notifications
            .iter()
            .map(WorkspaceNotification::to_wire_value)
            .collect()
    }
}

/// Output of [`Workspaces::close`].
#[derive(Clone, Debug, PartialEq)]
pub struct CloseWorkspaceResult {
    pub closed: bool,
    pub reply: Value,
}

/// Output of [`Workspaces::load_watch`].
#[derive(Clone, Debug, PartialEq)]
pub struct LoadWatchResult {
    pub load: HostLoad,
    pub reply: Value,
}

/// Output of [`Workspaces::on_hub_event`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HubEventOutcome {
    pub notifications: Vec<WorkspaceNotification>,
    pub cleanup_errors: Vec<&'static str>,
}

impl HubEventOutcome {
    pub fn notification_values(&self) -> Vec<Value> {
        self.notifications
            .iter()
            .map(WorkspaceNotification::to_wire_value)
            .collect()
    }
}

/// Verified host & hub generation for forwarding `action: "tunnels"` to `LiveRemoteTunnelsService`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTunnelsTarget {
    pub workspace_id: String,
    pub workspace_generation: u64,
    pub host_id: String,
    pub hub_generation: u64,
}

// ---------------------------------------------------------------------------
// Connection-local handle registries & projected wire records
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct TrackedProject {
    handle: String,
    path: String,
    name: String,
    missing: bool,
    pinned_at: Option<i64>,
    git: Option<bool>,
}

impl TrackedProject {
    fn to_wire_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("path".to_owned(), Value::String(self.path.clone()));
        obj.insert("name".to_owned(), Value::String(self.name.clone()));
        obj.insert("missing".to_owned(), Value::Bool(self.missing));
        obj.insert(
            "pinnedAt".to_owned(),
            self.pinned_at.map_or(Value::Null, Value::from),
        );
        obj.insert("handle".to_owned(), Value::String(self.handle.clone()));
        if let Some(git) = self.git {
            obj.insert("git".to_owned(), Value::Bool(git));
        }
        Value::Object(obj)
    }
}

#[derive(Default)]
struct ProjectDirectory {
    by_key: HashMap<String, TrackedProject>,
    by_handle: HashMap<String, String>,
}

impl ProjectDirectory {
    fn track_raw(&mut self, raw: &Value, platform: HostPlatform) -> Option<TrackedProject> {
        let obj = raw.as_object()?;
        let path = obj.get("path")?.as_str()?;
        platform.validate_project_path(path).ok()?;
        let archived = obj.get("archivedAt").is_some_and(|v| !v.is_null());
        if archived {
            return None;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(|s| sanitize_host_text(s, path))
            .unwrap_or_else(|| sanitize_host_text(path, path));
        let missing = obj.get("missing").and_then(Value::as_bool).unwrap_or(false);
        let pinned_at = match obj.get("pinnedAt") {
            None | Some(Value::Null) => None,
            Some(v) => json_i64_opt(Some(v)).filter(|&ts| ts >= 0),
        };
        let git = obj.get("git").and_then(Value::as_bool).or_else(|| {
            obj.get("repositories")
                .and_then(Value::as_array)
                .map(|repos| {
                    repos
                        .iter()
                        .any(|r| r.get("git").and_then(Value::as_bool) == Some(true))
                })
        });

        let key = platform.normalize_path_key(path);
        let handle = if let Some(existing) = self.by_key.get(&key) {
            existing.handle.clone()
        } else {
            if self.by_key.len() >= MAX_PROJECTS {
                return None;
            }
            generate_uuid_v4().ok()?
        };
        let tracked = TrackedProject {
            handle: handle.clone(),
            path: path.to_owned(),
            name,
            missing,
            pinned_at,
            git,
        };
        self.by_handle.insert(handle, key.clone());
        self.by_key.insert(key, tracked.clone());
        Some(tracked)
    }

    fn resolve_active(
        &self,
        path: &str,
        platform: HostPlatform,
    ) -> Result<&TrackedProject, &'static str> {
        platform.validate_project_path(path)?;
        let key = platform.normalize_path_key(path);
        let entry = self.by_key.get(&key).ok_or(PROJECT_UNAVAILABLE)?;
        if entry.missing {
            return Err(PROJECT_UNAVAILABLE);
        }
        Ok(entry)
    }

    fn by_handle(&self, handle: &str) -> Option<&TrackedProject> {
        let key = self.by_handle.get(handle)?;
        self.by_key.get(key)
    }

    fn by_handle_mut(&mut self, handle: &str) -> Option<&mut TrackedProject> {
        let key = self.by_handle.get(handle)?.clone();
        self.by_key.get_mut(&key)
    }

    fn handle_for_path(&self, path: &str, platform: HostPlatform) -> Option<&str> {
        let key = platform.normalize_path_key(path);
        self.by_key.get(&key).map(|p| p.handle.as_str())
    }

    fn remove_by_key(&mut self, key: &str) -> Option<TrackedProject> {
        let removed = self.by_key.remove(key)?;
        self.by_handle.remove(&removed.handle);
        Some(removed)
    }

    fn revoke_archived(&mut self, raw_projects: &[Value], platform: HostPlatform) {
        let mut active_keys = HashSet::new();
        for item in raw_projects {
            if let Some(tracked) = self.track_raw(item, platform) {
                active_keys.insert(platform.normalize_path_key(&tracked.path));
            }
        }
        let stale: Vec<String> = self
            .by_key
            .keys()
            .filter(|k| !active_keys.contains(*k))
            .cloned()
            .collect();
        for key in stale {
            let _ = self.remove_by_key(&key);
        }
    }
}

#[derive(Clone, Debug)]
struct BrowseTarget {
    path: String,
    name: String,
}

#[derive(Default)]
struct BrowseDirectory {
    roots: HashMap<String, BrowseTarget>,
    entries: HashMap<String, BrowseTarget>,
    current: Option<(String, BrowseTarget)>,
    parent: Option<(String, BrowseTarget)>,
}

impl BrowseDirectory {
    fn clear(&mut self) {
        self.roots.clear();
        self.entries.clear();
        self.current = None;
        self.parent = None;
    }

    fn lookup(&self, handle: &str) -> Option<&BrowseTarget> {
        if let Some((h, target)) = &self.current
            && h == handle
        {
            return Some(target);
        }
        if let Some((h, target)) = &self.parent
            && h == handle
        {
            return Some(target);
        }
        self.entries.get(handle).or_else(|| self.roots.get(handle))
    }
}

#[derive(Clone, Debug)]
struct TrackedSession {
    handle: String,
    id: String,
    agent_id: String,
    project_path: String,
    host_project_path: String,
    scratch: bool,
    title: Option<String>,
    status: String,
    origin: String,
    created_at: i64,
    updated_at: i64,
    permission_count: u64,
    pinned_at: Option<i64>,
    archived_at: Option<i64>,
    unread: Option<bool>,
    parent_id: Option<String>,
    background: bool,
    worktree: Option<Value>,
}

impl TrackedSession {
    fn to_wire_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), Value::String(self.id.clone()));
        obj.insert("agentId".to_owned(), Value::String(self.agent_id.clone()));
        obj.insert(
            "projectPath".to_owned(),
            Value::String(if self.scratch {
                String::new()
            } else {
                self.project_path.clone()
            }),
        );
        obj.insert(
            "title".to_owned(),
            self.title
                .as_deref()
                .map_or(Value::Null, |t| Value::String(t.to_owned())),
        );
        obj.insert("status".to_owned(), Value::String(self.status.clone()));
        obj.insert("createdAt".to_owned(), Value::from(self.created_at));
        obj.insert("updatedAt".to_owned(), Value::from(self.updated_at));
        obj.insert(
            "permissionCount".to_owned(),
            Value::from(self.permission_count),
        );
        obj.insert(
            "pinnedAt".to_owned(),
            self.pinned_at.map_or(Value::Null, Value::from),
        );
        obj.insert(
            "archivedAt".to_owned(),
            self.archived_at.map_or(Value::Null, Value::from),
        );
        if self.origin != "user" {
            obj.insert("origin".to_owned(), Value::String(self.origin.clone()));
        }
        obj.insert("child".to_owned(), Value::Bool(self.parent_id.is_some()));
        if let Some(parent_id) = &self.parent_id {
            obj.insert("parentId".to_owned(), Value::String(parent_id.clone()));
        }
        obj.insert("background".to_owned(), Value::Bool(self.background));
        if let Some(unread) = self.unread {
            obj.insert("unread".to_owned(), Value::Bool(unread));
        }
        if self.scratch {
            obj.insert("scratch".to_owned(), Value::Bool(true));
        }
        if let Some(wt) = &self.worktree {
            obj.insert("worktree".to_owned(), wt.clone());
        }
        obj.insert("handle".to_owned(), Value::String(self.handle.clone()));
        Value::Object(obj)
    }
}

#[derive(Default)]
struct SessionDirectory {
    by_id: HashMap<String, TrackedSession>,
    by_handle: HashMap<String, String>,
}

impl SessionDirectory {
    fn track_raw(&mut self, raw: &Value, platform: HostPlatform) -> Option<TrackedSession> {
        let obj = raw.as_object()?;
        let id = obj.get("id")?.as_str()?;
        parse_entry_id_str(id).ok()?;
        let agent_id = obj.get("agentId")?.as_str()?;
        if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
            return None;
        }
        if obj.get("prepared").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        let origin = obj.get("origin").and_then(Value::as_str).unwrap_or("user");
        if !matches!(
            origin,
            "user" | "routine" | "task" | "bot_main" | "bot_work" | "subagent"
        ) {
            return None;
        }
        let scratch = obj.get("scratch").and_then(Value::as_bool) == Some(true);
        let raw_project_path = obj.get("projectPath").and_then(Value::as_str).unwrap_or("");
        if !scratch {
            platform.validate_project_path(raw_project_path).ok()?;
        }
        let created_at = json_i64_opt(obj.get("createdAt"))?;
        let updated_at = json_i64_opt(obj.get("updatedAt")).unwrap_or(created_at);
        let pinned_at = match obj.get("pinnedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_i64_opt(Some(v)).filter(|&ts| ts >= 0)?),
        };
        let archived_at = match obj.get("archivedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_i64_opt(Some(v)).filter(|&ts| ts >= 0)?),
        };
        let title = match obj.get("title") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return None,
        };
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("ready")
            .to_owned();
        let permission_count = json_u64_opt(obj.get("permissionCount")).unwrap_or(0);
        let unread = match obj.get("attention").and_then(Value::as_str) {
            None => None,
            Some("none" | "permission" | "error") => Some(false),
            Some("unread") => Some(true),
            Some(_) => return None,
        };
        let parent_id = obj
            .get("parentId")
            .and_then(Value::as_str)
            .filter(|pid| *pid != id && parse_entry_id_str(pid).is_ok())
            .map(str::to_owned);
        let background = obj.get("workPending").and_then(Value::as_bool) == Some(true)
            || obj
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let worktree = project_live_worktree(obj.get("worktree"));

        let handle = if let Some(existing) = self.by_id.get(id) {
            // A session must never silently change identity or drop worktree metadata.
            if (existing.worktree.is_some() && worktree.is_none())
                || existing.scratch != scratch
                || existing.host_project_path != raw_project_path
                || existing.created_at != created_at
            {
                return None;
            }
            existing.handle.clone()
        } else {
            if self.by_id.len() >= MAX_SESSIONS {
                return None;
            }
            generate_uuid_v4().ok()?
        };

        let tracked = TrackedSession {
            handle: handle.clone(),
            id: id.to_owned(),
            agent_id: agent_id.to_owned(),
            project_path: if scratch {
                String::new()
            } else {
                raw_project_path.to_owned()
            },
            host_project_path: raw_project_path.to_owned(),
            scratch,
            title,
            status,
            origin: origin.to_owned(),
            created_at,
            updated_at,
            permission_count,
            pinned_at,
            archived_at,
            unread,
            parent_id,
            background,
            worktree,
        };
        self.by_handle.insert(handle, id.to_owned());
        self.by_id.insert(id.to_owned(), tracked.clone());
        Some(tracked)
    }

    fn get(&self, id: &str) -> Option<&TrackedSession> {
        self.by_id.get(id)
    }

    fn by_handle(&self, handle: &str) -> Option<&TrackedSession> {
        let id = self.by_handle.get(handle)?;
        self.by_id.get(id)
    }

    fn remove(&mut self, id: &str) -> Option<TrackedSession> {
        let removed = self.by_id.remove(id)?;
        self.by_handle.remove(&removed.handle);
        Some(removed)
    }
}

fn project_live_worktree(raw: Option<&Value>) -> Option<Value> {
    let val = raw?;
    if val.is_null() {
        return None;
    }
    let Some(obj) = val.as_object() else {
        return Some(json!({ "branch": "", "path": "", "base": "", "state": "missing" }));
    };
    let branch = obj.get("branch").and_then(Value::as_str).unwrap_or("");
    let wt_path = obj.get("path").and_then(Value::as_str).unwrap_or("");
    let base = obj.get("base").and_then(Value::as_str).unwrap_or("");
    let state = match obj.get("state").and_then(Value::as_str) {
        Some(
            s @ ("creating" | "setup" | "setup-failed" | "ready" | "missing" | "removed" | "gone"),
        ) => s,
        _ => "missing",
    };
    let mut out = Map::new();
    out.insert("branch".to_owned(), Value::String(branch.to_owned()));
    out.insert("path".to_owned(), Value::String(wt_path.to_owned()));
    if let Some(cwd_val) = obj.get("cwd") {
        let cwd = cwd_val.as_str().unwrap_or("");
        out.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
    }
    out.insert("base".to_owned(), Value::String(base.to_owned()));
    out.insert("state".to_owned(), Value::String(state.to_owned()));
    Some(Value::Object(out))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProjectedAgent {
    id: String,
    name: String,
    state: &'static str,
}

impl ProjectedAgent {
    fn to_wire_value(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "state": self.state,
            "models": [],
            "modes": [],
        })
    }
}

#[derive(Default)]
struct AgentCatalog {
    by_id: HashMap<String, ProjectedAgent>,
}

impl AgentCatalog {
    fn parse_status(raw: &Value) -> Option<ProjectedAgent> {
        let obj = raw.as_object()?;
        let id = obj.get("id")?.as_str()?;
        if !is_agent_id(id) || harness_of(id) == "fake-agent" {
            return None;
        }
        if obj.get("harnessId").and_then(Value::as_str) == Some("fake-agent") {
            return None;
        }
        if obj.get("registered").and_then(Value::as_bool) == Some(false)
            || obj.get("uninstalled").and_then(Value::as_bool) == Some(true)
            || obj.get("hidden").and_then(Value::as_bool) == Some(true)
            || obj.get("disabled").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(|s| sanitize_host_text(s, id))
            .unwrap_or_else(|| id.to_owned());
        let state = project_agent_state(obj);
        Some(ProjectedAgent {
            id: id.to_owned(),
            name,
            state,
        })
    }

    fn replace_from_list(&mut self, statuses: &[Value]) -> Vec<Value> {
        self.by_id.clear();
        for status in statuses.iter().take(MAX_AGENTS) {
            if let Some(agent) = Self::parse_status(status) {
                self.by_id.insert(agent.id.clone(), agent);
            }
        }
        self.projected_wire_list()
    }

    fn update_status(&mut self, raw: &Value) -> bool {
        let Some(id) = raw.get("id").and_then(Value::as_str) else {
            return false;
        };
        if !is_agent_id(id) || harness_of(id) == "fake-agent" {
            return false;
        }
        match Self::parse_status(raw) {
            Some(next) => {
                let changed = self.by_id.get(&next.id) != Some(&next);
                if self.by_id.len() < MAX_AGENTS || self.by_id.contains_key(&next.id) {
                    self.by_id.insert(next.id.clone(), next);
                }
                changed
            }
            None => self.by_id.remove(id).is_some(),
        }
    }

    fn remove(&mut self, agent_id: &str) -> bool {
        self.by_id.remove(agent_id).is_some()
    }

    fn is_usable(&self, agent_id: &str) -> bool {
        self.by_id
            .get(agent_id)
            .is_some_and(|a| matches!(a.state, "available" | "unchecked"))
    }

    fn projected_wire_list(&self) -> Vec<Value> {
        let mut ids: Vec<String> = self.by_id.keys().cloned().collect();
        sort_agent_ids(&mut ids, &[]);
        ids.into_iter()
            .filter_map(|id| self.by_id.get(&id).map(ProjectedAgent::to_wire_value))
            .collect()
    }
}

fn project_agent_state(obj: &Map<String, Value>) -> &'static str {
    if obj.get("credentialExpired").and_then(Value::as_bool) == Some(true)
        || obj.get("signIn").and_then(Value::as_str) == Some("required")
    {
        return "auth_required";
    }
    let state = obj
        .get("state")
        .or_else(|| obj.get("availability"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let pkg_missing = obj
        .get("package")
        .and_then(Value::as_object)
        .is_some_and(|p| p.get("installed").and_then(Value::as_bool) == Some(false));
    if state == "not-installed" || pkg_missing {
        return "missing";
    }
    let cli_problem = obj
        .get("cli")
        .and_then(|c| c.get("installed"))
        .and_then(|i| i.get("problem"))
        .is_some_and(|v| !v.is_null());
    if cli_problem {
        return "unavailable";
    }
    if state == "ready" {
        return "available";
    }
    if state == "available" {
        return if obj.get("signIn").and_then(Value::as_str) == Some("signed-in") {
            "available"
        } else {
            "unchecked"
        };
    }
    "unavailable"
}

#[derive(Clone, Debug)]
struct CheckedDraft {
    agent_id: String,
    project: Option<String>,
    model_option_id: Option<String>,
    model_choices: HashSet<String>,
    mode_option_id: Option<String>,
    mode_choices: HashSet<String>,
}

struct RowBinding {
    replica: RemoteThreadReplica,
    request_pages: RequestPagesState,
}

// ---------------------------------------------------------------------------
// Single generation-pinned remote Workspace
// ---------------------------------------------------------------------------

/// One generation-pinned remote host workspace bound exclusively to a single
/// [`HubRequestChannel`] (never reused across reconnects or hosts).
pub struct Workspace {
    workspace_id: String,
    host_id: String,
    workspace_generation: u64,
    hub_generation: u64,
    host_platform: HostPlatform,
    host_meta: SafeRemoteHostMeta,
    channel: Arc<dyn WorkspaceRpcChannel>,
    state: WorkspaceState,
    allow_cleanup_rpc: bool,
    terminal_allowed: bool,
    supports_load: bool,
    supports_host_fs: bool,
    visible: bool,
    shown_sessions: bool,
    watching_load: bool,
    projects: ProjectDirectory,
    browse: BrowseDirectory,
    sessions: SessionDirectory,
    agents: AgentCatalog,
    drafts: HashMap<usize, CheckedDraft>,
    rows: HashMap<usize, RowBinding>,
    watched_sessions: HashSet<String>,
    watched_file_projects: HashSet<String>,
    watched_git_projects: HashSet<String>,
    attached_terminals: HashMap<String, usize>,
    cleanup_timeout: Duration,
}

impl fmt::Debug for Workspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Workspace")
            .field("workspace_id", &self.workspace_id)
            .field("host_id", &self.host_id)
            .field("workspace_generation", &self.workspace_generation)
            .field("hub_generation", &self.hub_generation)
            .field("host_platform", &self.host_platform)
            .field("state", &self.state)
            .field("terminal_allowed", &self.terminal_allowed)
            .field("watching_load", &self.watching_load)
            .finish()
    }
}

impl Workspace {
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    pub fn generation(&self) -> u64 {
        self.workspace_generation
    }

    pub fn hub_generation(&self) -> u64 {
        self.hub_generation
    }

    pub fn host_platform(&self) -> HostPlatform {
        self.host_platform
    }

    pub fn host_meta(&self) -> &SafeRemoteHostMeta {
        &self.host_meta
    }

    pub fn state(&self) -> WorkspaceState {
        self.state
    }

    pub fn terminal_allowed(&self) -> bool {
        self.terminal_allowed
    }

    pub fn supports_load(&self) -> bool {
        self.supports_load
    }

    pub fn supports_host_fs(&self) -> bool {
        self.supports_host_fs
    }

    pub fn watching_load(&self) -> bool {
        self.watching_load
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn bound_session(&self, row_id: usize) -> Option<&str> {
        self.rows.get(&row_id).map(|b| b.replica.session_id())
    }

    pub fn project_handle(&self, path: &str) -> Option<&str> {
        self.projects.handle_for_path(path, self.host_platform)
    }

    pub fn session_handle(&self, session_id: &str) -> Option<&str> {
        self.sessions.get(session_id).map(|s| s.handle.as_str())
    }

    pub fn attached_terminals(&self) -> HashSet<String> {
        self.attached_terminals.keys().cloned().collect()
    }

    pub fn watched_sessions(&self) -> &HashSet<String> {
        &self.watched_sessions
    }

    pub fn watched_file_projects(&self) -> &HashSet<String> {
        &self.watched_file_projects
    }

    pub fn watched_git_projects(&self) -> &HashSet<String> {
        &self.watched_git_projects
    }

    fn is_open(&self) -> bool {
        self.state == WorkspaceState::Open
    }

    fn channel_matches_generation(&self) -> bool {
        self.channel.is_active()
            && self.channel.host_id() == self.host_id
            && self.channel.generation() == self.hub_generation
    }

    fn frame_notification(&self, frame: Value) -> WorkspaceNotification {
        WorkspaceNotification::Frame {
            workspace_id: self.workspace_id.clone(),
            generation: self.workspace_generation,
            frame,
        }
    }

    fn rpc_request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, &'static str> {
        if !is_remote_host_method_allowed(method, &params) {
            return Err(OPERATION_RESTRICTED);
        }
        match self.state {
            WorkspaceState::Open => {
                if !self.channel_matches_generation() {
                    return Err(SESSION_CLOSED);
                }
                if method == "sessions.show" {
                    self.shown_sessions = is_non_empty_show_params(&params);
                } else if method == "host.load.watch" {
                    self.watching_load = true;
                } else if method == "host.load.unwatch" {
                    self.watching_load = false;
                }
                self.channel
                    .request(method, params, timeout)
                    .map_err(|err| map_hub_error(&err, REQUEST_FAILED))
            }
            WorkspaceState::Closing
                if self.allow_cleanup_rpc
                    && (CLEANUP_UNWATCH_METHODS.contains(&method)
                        || (method == "sessions.show" && is_clear_show_params(&params))) =>
            {
                if method == "host.load.unwatch" {
                    self.watching_load = false;
                }
                if method == "sessions.show" {
                    self.shown_sessions = false;
                }
                self.channel
                    .request(method, params, timeout)
                    .map_err(|err| map_hub_error(&err, CLEANUP_FAILED))
            }
            _ => Err(SESSION_CLOSED),
        }
    }

    fn terminal_rpc_request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, &'static str> {
        if !ALLOWED_REMOTE_TERMINAL_METHODS.contains(&method) {
            return Err(OPERATION_RESTRICTED);
        }
        let Some(obj) = params.as_object() else {
            return Err(INVALID_REQUEST);
        };
        if method == "terminals.create" && obj.contains_key("command") {
            return Err(OPERATION_RESTRICTED);
        }
        if !self.terminal_allowed {
            return Err(OPERATION_RESTRICTED);
        }
        match self.state {
            WorkspaceState::Open => {
                if !self.channel_matches_generation() {
                    return Err(SESSION_CLOSED);
                }
                self.channel
                    .terminal_request(method, params, timeout)
                    .map_err(|err| map_hub_error(&err, REQUEST_FAILED))
            }
            WorkspaceState::Closing
                if self.allow_cleanup_rpc && TERMINAL_CLEANUP_METHODS.contains(&method) =>
            {
                self.channel
                    .terminal_request(method, params, timeout)
                    .map_err(|err| map_hub_error(&err, CLEANUP_FAILED))
            }
            _ => Err(SESSION_CLOSED),
        }
    }

    fn bootstrap(&mut self) -> Result<Vec<WorkspaceNotification>, &'static str> {
        let raw_projects = self.rpc_request("projects.list", Value::Null, None)?;
        let raw_sessions =
            self.rpc_request("sessions.list", json!({ "excludeArchived": true }), None)?;
        let raw_agents = self.rpc_request("agents.list", Value::Null, None)?;

        let projects_arr = raw_projects.as_array().ok_or(HOST_START_FAILED)?;
        let mut wire_projects = Vec::with_capacity(projects_arr.len().min(MAX_PROJECTS));
        for item in projects_arr.iter().take(MAX_PROJECTS) {
            if let Some(tracked) = self.projects.track_raw(item, self.host_platform) {
                wire_projects.push(tracked.to_wire_value());
            }
        }

        let sessions_arr = raw_sessions.as_array().ok_or(HOST_START_FAILED)?;
        let mut wire_sessions = Vec::with_capacity(sessions_arr.len().min(MAX_SESSIONS));
        for item in sessions_arr.iter().take(MAX_SESSIONS) {
            if let Some(tracked) = self.sessions.track_raw(item, self.host_platform) {
                wire_sessions.push(tracked.to_wire_value());
            }
        }

        let agents_arr = raw_agents.as_array().ok_or(HOST_START_FAILED)?;
        let wire_agents = self.agents.replace_from_list(agents_arr);

        Ok(vec![
            self.frame_notification(json!({
                "v": 1,
                "op": "catalog",
                "projects": wire_projects,
                "sessions": wire_sessions,
            })),
            self.frame_notification(json!({
                "v": 1,
                "op": "agents",
                "agents": wire_agents,
            })),
        ])
    }

    /// Starts or renews `host.load.watch` on this generation-pinned workspace.
    pub fn load_watch(&mut self) -> Result<LoadWatchResult, &'static str> {
        if !self.is_open() {
            return Err(SESSION_CLOSED);
        }
        let raw = match self.rpc_request("host.load.watch", Value::Null, None) {
            Ok(val) => val,
            Err(err) => {
                self.watching_load = false;
                return Err(err);
            }
        };
        let Some(load_val) = raw.get("load") else {
            self.watching_load = false;
            return Err(REQUEST_FAILED);
        };
        let Some(load) = validate_host_load(load_val) else {
            self.watching_load = false;
            return Err(REQUEST_FAILED);
        };
        let reply = json!({ "action": "loadWatch", "load": load });
        Ok(LoadWatchResult { load, reply })
    }

    /// Stops `host.load.watch` on this generation-pinned workspace.
    pub fn load_unwatch(&mut self) -> Result<Value, &'static str> {
        if !self.is_open() {
            return Ok(json!({ "action": "loadUnwatch", "ok": false }));
        }
        let _ = self.rpc_request("host.load.unwatch", Value::Null, None)?;
        Ok(json!({ "action": "loadUnwatch", "ok": true }))
    }

    /// Dispatches a validated inner GPUI remote command (`action: "send"` payload `request`).
    ///
    /// Returns the `{ "action": "send", "ok": true }` acknowledgement and any projected GPUI
    /// `frame` notifications. Once the workspace is open, unsupported actions emit safe wire
    /// error/failure frames.
    pub fn send_request(&mut self, request: &Value) -> Result<SendWorkspaceResult, &'static str> {
        if !self.is_open() {
            return Err(SESSION_CLOSED);
        }
        validate_remote_command(request)?;

        let obj = request.as_object().ok_or(INVALID_REQUEST)?;
        let op = obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let Some(row_id) = parse_session_index(obj.get("id")) else {
            return Ok(SendWorkspaceResult {
                reply: json!({ "action": "send", "ok": true }),
                notifications: vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_SESSION_ID }),
                )],
            });
        };

        let notifications = match op {
            "visibility" => self.handle_visibility(obj),
            "addproject" => self.handle_add_project(row_id, obj),
            "checkagent" => self.handle_check_agent(row_id, obj),
            "open" => self.handle_open_session(row_id, obj),
            "detach" => self.handle_detach_session(row_id, obj),
            "retry" => self.handle_retry(row_id, obj),
            "create" => self.handle_create(row_id, obj),
            "prompt" => self.handle_prompt(row_id, obj),
            "choose" => self.handle_choose(row_id, obj),
            "cancel" => self.handle_cancel(row_id, obj),
            "page" => self.handle_page(row_id, obj),
            "queue" => self.handle_queue(row_id, obj),
            "unqueue" => self.handle_unqueue(row_id, obj),
            "sendnow" => self.handle_send_now(row_id, obj),
            "resume" => self.handle_resume_queue(row_id, obj),
            "context" => self.handle_context(row_id, obj),
            "requests" => self.handle_requests(row_id, obj),
            "threadmedia" => self.handle_thread_media(row_id, obj),
            "sideask" | "sidestop" | "sideunqueue" | "sideclear" => {
                self.handle_side_command(row_id, op, obj)
            }
            "service" => self.handle_service(row_id, obj),
            _ => return Err(UNSUPPORTED_OP),
        };

        Ok(SendWorkspaceResult {
            reply: json!({ "action": "send", "ok": true }),
            notifications,
        })
    }

    fn handle_visibility(&mut self, obj: &Map<String, Value>) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "visible"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(visible) = obj.get("visible").and_then(Value::as_bool) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        self.visible = visible;
        let _ = self.sync_shown_sessions();
        Vec::new()
    }

    fn handle_add_project(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "path"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(raw_path) = obj.get("path").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_PATH })),
            ];
        };
        if let Err(code) = self.host_platform.validate_project_path(raw_path) {
            return vec![self.frame_notification(json!({ "v": 1, "op": "error", "error": code }))];
        }
        match self.rpc_request("projects.add", json!({ "path": raw_path }), None) {
            Ok(added) => match self.projects.track_raw(&added, self.host_platform) {
                Some(tracked) => vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "project",
                    "id": row_id,
                    "project": tracked.to_wire_value(),
                }))],
                None => vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "addproject",
                    "id": row_id,
                    "error": "project_add_failed",
                }))],
            },
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "addproject",
                "id": row_id,
                "error": code,
            }))],
        }
    }

    fn handle_check_agent(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(
            obj,
            &[
                "v", "op", "id", "token", "project", "agent", "preview", "accept", "model",
            ],
        )
        .is_err()
        {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(token) = parse_u32_opt(obj.get("token")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some(project_raw) = obj.get("project").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_PATH })),
            ];
        };
        if !project_raw.is_empty()
            && let Err(code) = self.host_platform.validate_project_path(project_raw)
        {
            return vec![self.frame_notification(json!({ "v": 1, "op": "error", "error": code }))];
        }
        let Some(agent_id) = obj.get("agent").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        if parse_entry_id_str(agent_id).is_err() {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }

        let preview = match obj.get("preview") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let accept = match obj.get("accept") {
            None => None,
            Some(v) => match parse_u32_opt(Some(v)) {
                Some(n) => Some(n),
                None => {
                    return vec![self.frame_notification(
                        json!({ "v": 1, "op": "error", "error": INVALID_TOKEN }),
                    )];
                }
            },
        };
        let requested_model = match obj.get("model") {
            None => None,
            Some(Value::String(s)) if parse_entry_id_str(s).is_ok() => Some(s.as_str()),
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        if (preview && accept.is_some()) || (requested_model.is_some() && accept.is_none()) {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }

        if self.rows.contains_key(&row_id) {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "checkagent",
                "id": row_id,
                "token": token,
                "error": INVALID_SESSION_ID,
            }))];
        }
        let project_key = if project_raw.is_empty() {
            None
        } else {
            match self
                .projects
                .resolve_active(project_raw, self.host_platform)
            {
                Ok(p) => Some(p.path.clone()),
                Err(code) => {
                    return vec![self.frame_notification(json!({
                        "v": 1,
                        "op": "failure",
                        "action": "checkagent",
                        "id": row_id,
                        "token": token,
                        "error": code,
                    }))];
                }
            }
        };
        if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "checkagent",
                "id": row_id,
                "token": token,
                "error": INVALID_REQUEST,
            }))];
        }

        let statuses = match self.rpc_request("agents.check", json!({ "agentId": agent_id }), None)
        {
            Ok(v) => v,
            Err(code) => {
                return vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "checkagent",
                    "id": row_id,
                    "token": token,
                    "error": code,
                }))];
            }
        };
        let raw_match = statuses.as_array().and_then(|arr| {
            arr.iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        });
        let Some(projected) = raw_match.and_then(AgentCatalog::parse_status) else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "checkagent",
                "id": row_id,
                "token": token,
                "error": AGENT_UNAVAILABLE,
            }))];
        };
        if let Some(raw_status) = raw_match {
            let _ = self.agents.update_status(raw_status);
        }

        let options_val = self.rpc_request("agents.options", Value::Null, None).ok();
        let checked_opts = project_checked_agent_options(
            options_val.as_ref(),
            agent_id,
            project_key.as_deref(),
            self.host_platform,
        );
        if !preview {
            if matches!(projected.state, "available" | "unchecked") {
                self.drafts.insert(
                    row_id,
                    CheckedDraft {
                        agent_id: projected.id.clone(),
                        project: project_key,
                        model_option_id: checked_opts.model_option_id,
                        model_choices: checked_opts.model_choices,
                        mode_option_id: checked_opts.mode_option_id,
                        mode_choices: checked_opts.mode_choices,
                    },
                );
            } else {
                self.drafts.remove(&row_id);
            }
        }
        let mut agent_obj = Map::new();
        agent_obj.insert("id".to_owned(), Value::String(projected.id));
        agent_obj.insert("name".to_owned(), Value::String(projected.name));
        agent_obj.insert(
            "state".to_owned(),
            Value::String(projected.state.to_owned()),
        );
        agent_obj.insert("models".to_owned(), Value::Array(checked_opts.models));
        agent_obj.insert("modes".to_owned(), Value::Array(checked_opts.modes));
        if let Some(m) = checked_opts.model {
            agent_obj.insert("model".to_owned(), Value::String(m));
        }
        if let Some(m) = checked_opts.mode {
            agent_obj.insert("mode".to_owned(), Value::String(m));
        }
        vec![self.frame_notification(json!({
            "v": 1,
            "op": "agent",
            "id": row_id,
            "token": token,
            "agent": Value::Object(agent_obj),
        }))]
    }

    fn bind_and_open_session(
        &mut self,
        row_id: usize,
        epoch: u32,
        session_id: &str,
    ) -> Result<WorkspaceNotification, &'static str> {
        if row_id > 10_000 {
            return Err(INVALID_SESSION_ID);
        }
        if self.sessions.get(session_id).is_none() {
            return Err(NOT_FOUND);
        }
        // Prevent binding the same session simultaneously to two rows.
        if self
            .rows
            .iter()
            .any(|(&other_row, b)| other_row != row_id && b.replica.session_id() == session_id)
        {
            return Err(INVALID_SESSION_ID);
        }

        let opened = self.rpc_request("sessions.open", json!({ "sessionId": session_id }), None)?;
        self.rpc_request("sessions.watch", json!({ "sessionId": session_id }), None)?;

        let title = self.sessions.get(session_id).and_then(|s| s.title.clone());
        let (replica, thread_frame) = RemoteThreadReplica::from_snapshot(
            row_id,
            epoch,
            session_id,
            &opened,
            title.as_deref(),
        )?;

        if let Some(prev) = self.rows.remove(&row_id) {
            self.maybe_unwatch_session(prev.replica.session_id());
        }
        self.drafts.remove(&row_id);
        self.watched_sessions.insert(session_id.to_owned());
        self.rows.insert(
            row_id,
            RowBinding {
                replica,
                request_pages: RequestPagesState::default(),
            },
        );
        let _ = self.sync_shown_sessions();
        Ok(self.frame_notification(thread_frame))
    }

    fn handle_create(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(
            obj,
            &[
                "v",
                "op",
                "id",
                "epoch",
                "project",
                "agent",
                "model",
                "mode",
                "worktree",
                "text",
                "attachments",
                "terminalRefs",
                "hostMentions",
            ],
        )
        .is_err()
        {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(epoch) = parse_u32_opt(obj.get("epoch")).filter(|&e| e > 0) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some(project_raw) = obj.get("project").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_PATH })),
            ];
        };
        if !project_raw.is_empty()
            && let Err(code) = self.host_platform.validate_project_path(project_raw)
        {
            return vec![self.frame_notification(json!({ "v": 1, "op": "error", "error": code }))];
        }
        let Some(agent_id) = obj.get("agent").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        if parse_entry_id_str(agent_id).is_err() {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }
        let model = match obj.get("model") {
            None => None,
            Some(Value::String(s)) if parse_entry_id_str(s).is_ok() => Some(s.as_str()),
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let mode = match obj.get("mode") {
            None => None,
            Some(Value::String(s)) if parse_entry_id_str(s).is_ok() => Some(s.as_str()),
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let worktree = match obj.get("worktree") {
            None => None,
            Some(wt) => match parse_create_worktree(wt, self.host_platform) {
                Ok(valid) => {
                    if project_raw.is_empty() {
                        return vec![self.frame_notification(
                            json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                        )];
                    }
                    Some(valid)
                }
                Err(code) => {
                    return vec![
                        self.frame_notification(json!({ "v": 1, "op": "error", "error": code })),
                    ];
                }
            },
        };
        let msg = match parse_live_message(obj) {
            Ok(parsed) => parsed,
            Err(code) => {
                return vec![
                    self.frame_notification(json!({ "v": 1, "op": "error", "error": code })),
                ];
            }
        };

        let fail_create = |ws: &Workspace, error: &'static str| {
            vec![ws.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "create",
                "id": row_id,
                "epoch": epoch,
                "error": error,
            }))]
        };

        if row_id > 10_000 || self.rows.contains_key(&row_id) {
            return fail_create(self, INVALID_SESSION_ID);
        }
        if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
            return fail_create(self, INVALID_REQUEST);
        }
        let resolved_project = if project_raw.is_empty() {
            None
        } else {
            match self
                .projects
                .resolve_active(project_raw, self.host_platform)
            {
                Ok(p) => Some(p.path.clone()),
                Err(code) => return fail_create(self, code),
            }
        };

        let Some(draft) = self.drafts.get(&row_id).cloned() else {
            return fail_create(self, AGENT_UNAVAILABLE);
        };
        if draft.agent_id != agent_id || draft.project != resolved_project {
            return fail_create(self, AGENT_UNAVAILABLE);
        }
        if !self.agents.is_usable(agent_id) {
            return fail_create(self, AGENT_UNAVAILABLE);
        }

        let mut options = Map::new();
        if let Some(m) = model {
            let Some(ref opt_id) = draft.model_option_id else {
                return fail_create(self, INVALID_REQUEST);
            };
            if !draft.model_choices.contains(m) {
                return fail_create(self, INVALID_REQUEST);
            }
            options.insert(opt_id.clone(), Value::String(m.to_owned()));
        }
        if let Some(m) = mode {
            let Some(ref opt_id) = draft.mode_option_id else {
                return fail_create(self, INVALID_REQUEST);
            };
            if !draft.mode_choices.contains(m) {
                return fail_create(self, INVALID_REQUEST);
            }
            options.insert(opt_id.clone(), Value::String(m.to_owned()));
        }

        let staged = match stage_remote_attachments(
            &msg.attachments,
            resolved_project.as_deref(),
            self.host_platform,
            msg.text.len(),
            &mut |method, params, bytes| self.request_with_source(method, params, bytes),
        ) {
            Ok(s) => s,
            Err(code) => return fail_create(self, code),
        };
        let prompt_content = build_user_content(&msg.text, &msg.terminal_refs, &staged);

        let mut params = Map::new();
        params.insert("agentId".to_owned(), Value::String(agent_id.to_owned()));
        params.insert(
            "projectPath".to_owned(),
            resolved_project.map_or(Value::Null, Value::String),
        );
        params.insert("prompt".to_owned(), Value::Array(prompt_content));
        if !options.is_empty() {
            params.insert("options".to_owned(), Value::Object(options));
        }
        if let Some(wt) = worktree {
            params.insert("worktree".to_owned(), wt);
        }

        let created = match self.rpc_request("sessions.create", Value::Object(params), None) {
            Ok(val) => val,
            Err(code) => {
                release_remote_attachments(&staged, &mut |method, p| {
                    self.rpc_request(method, p, None)
                });
                return fail_create(self, code);
            }
        };

        let Some(tracked) = self.sessions.track_raw(&created, self.host_platform) else {
            return fail_create(self, "create_failed");
        };
        self.drafts.remove(&row_id);

        let mut out = vec![self.frame_notification(json!({
            "v": 1,
            "op": "created",
            "id": row_id,
            "session": tracked.to_wire_value(),
        }))];

        // Creation accepted the prompt; if opening fails, report open failure without repeating create.
        match self.bind_and_open_session(row_id, epoch, &tracked.id) {
            Ok(thread_frame) => out.push(thread_frame),
            Err(code) => out.push(self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "open",
                "id": row_id,
                "epoch": epoch,
                "error": code,
            }))),
        }
        out
    }

    fn handle_open_session(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "epoch", "session"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(epoch) = parse_u32_opt(obj.get("epoch")).filter(|&e| e > 0) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some(session_id) = obj.get("session").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        if parse_entry_id_str(session_id).is_err() {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }
        match self.bind_and_open_session(row_id, epoch, session_id) {
            Ok(frame) => vec![frame],
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "open",
                "id": row_id,
                "epoch": epoch,
                "error": code,
            }))],
        }
    }

    fn handle_detach_session(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "epoch"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(epoch) = parse_u32_opt(obj.get("epoch")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        if self
            .rows
            .get(&row_id)
            .is_some_and(|binding| binding.replica.epoch() == epoch)
            && let Some(prev) = self.rows.remove(&row_id)
        {
            self.maybe_unwatch_session(prev.replica.session_id());
            let _ = self.sync_shown_sessions();
        }
        Vec::new()
    }

    fn handle_retry(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "epoch"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(epoch) = parse_u32_opt(obj.get("epoch")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some(session_id) = self
            .rows
            .get(&row_id)
            .filter(|b| b.replica.epoch() == epoch && b.replica.can_retry())
            .map(|b| b.replica.session_id().to_owned())
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "retry",
                "id": row_id,
                "epoch": epoch,
                "error": "retry_failed",
            }))];
        };
        match self.rpc_request("sessions.retry", json!({ "sessionId": session_id }), None) {
            Ok(_) => Vec::new(),
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "retry",
                "id": row_id,
                "epoch": epoch,
                "error": code,
            }))],
        }
    }

    fn handle_prompt(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(
            obj,
            &[
                "v",
                "op",
                "id",
                "unarchive",
                "text",
                "attachments",
                "terminalRefs",
                "hostMentions",
            ],
        )
        .is_err()
        {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let unarchive = match obj.get("unarchive") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let msg = match parse_live_message(obj) {
            Ok(parsed) => parsed,
            Err(code) => {
                return vec![
                    self.frame_notification(json!({ "v": 1, "op": "error", "error": code })),
                ];
            }
        };
        let Some(session_id) = self.require_writable_bound_session(row_id, unarchive) else {
            let code = if self.rows.contains_key(&row_id) {
                SESSION_CLOSED
            } else {
                SESSION_NOT_STARTED
            };
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "prompt",
                "id": row_id,
                "error": code,
            }))];
        };
        let attachment_project = match self.resolve_session_attachment_project(&session_id) {
            Ok(p) => p,
            Err(code) if !msg.attachments.is_empty() => {
                return vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "prompt",
                    "id": row_id,
                    "error": code,
                }))];
            }
            Err(_) => None,
        };
        let staged = match stage_remote_attachments(
            &msg.attachments,
            attachment_project.as_deref(),
            self.host_platform,
            msg.text.len(),
            &mut |method, params, bytes| self.request_with_source(method, params, bytes),
        ) {
            Ok(s) => s,
            Err(code) => {
                return vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "prompt",
                    "id": row_id,
                    "error": code,
                }))];
            }
        };
        let content = build_user_content(&msg.text, &msg.terminal_refs, &staged);
        let mut params = json!({
            "sessionId": session_id,
            "content": content,
        });
        if unarchive {
            params["unarchive"] = Value::Bool(true);
        }
        match self.rpc_request("sessions.prompt", params, None) {
            Ok(_) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "accepted",
                "id": row_id,
            }))],
            Err(code) => {
                release_remote_attachments(&staged, &mut |method, p| {
                    self.rpc_request(method, p, None)
                });
                vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "prompt",
                    "id": row_id,
                    "error": code,
                }))]
            }
        }
    }

    fn handle_choose(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(
            obj,
            &[
                "v", "op", "id", "entry", "request", "option", "binding", "note", "answers",
                "fields",
            ],
        )
        .is_err()
        {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let (Some(entry), Some(request_id)) = (
            obj.get("entry").and_then(Value::as_str),
            obj.get("request").and_then(Value::as_str),
        ) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        if parse_entry_id_str(entry).is_err() || parse_entry_id_str(request_id).is_err() {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }
        if let Some(option) = obj.get("option")
            && option
                .as_str()
                .is_none_or(|id| parse_entry_id_str(id).is_err())
        {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }
        let binding_hash = match obj.get("binding") {
            None => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let note = match parse_choose_note(obj.get("note")) {
            Ok(n) => n,
            Err(code) => {
                return vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "error",
                    "error": code,
                }))];
            }
        };
        let Some(binding) = self.rows.get(&row_id) else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "choose",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        let params =
            match binding
                .replica
                .choose(entry, request_id, obj, binding_hash, note.as_deref())
            {
                Ok(params) => params,
                Err(code) => {
                    return vec![self.frame_notification(json!({
                        "v":1, "op":"failure", "action":"choose", "id":row_id,
                        "entry":entry, "error":code,
                    }))];
                }
            };
        if let Some(b) = self.rows.get_mut(&row_id) {
            b.replica.mark_permission_answered(request_id, entry);
        }
        match self.rpc_request("permissions.respond", params, None) {
            Ok(_) => Vec::new(),
            Err(code) => {
                if let Some(b) = self.rows.get_mut(&row_id) {
                    b.replica.unmark_permission_answered(request_id);
                }
                vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "choose",
                    "id": row_id,
                    "entry": entry,
                    "error": code,
                }))]
            }
        }
    }

    fn handle_cancel(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(session_id) = self
            .rows
            .get(&row_id)
            .map(|b| b.replica.session_id().to_owned())
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "cancel",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        match self.rpc_request("sessions.cancel", json!({ "sessionId": session_id }), None) {
            Ok(_) => Vec::new(),
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "cancel",
                "id": row_id,
                "error": code,
            }))],
        }
    }

    fn handle_page(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some((session_id, before)) = self
            .rows
            .get(&row_id)
            .map(|b| (b.replica.session_id().to_owned(), b.replica.older()))
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "page",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        let mut params = Map::new();
        params.insert("sessionId".to_owned(), Value::String(session_id.clone()));
        if let Some(cursor) = before {
            params.insert("before".to_owned(), Value::from(cursor));
        }
        match self.rpc_request("sessions.page", Value::Object(params), None) {
            Ok(page) => {
                let title = self.sessions.get(&session_id).and_then(|s| s.title.clone());
                let projected = match self.rows.get_mut(&row_id) {
                    Some(binding) => binding.replica.prepend_older_page(&page, title.as_deref()),
                    None => return Vec::new(),
                };
                match projected {
                    Ok(frame) => vec![self.frame_notification(frame)],
                    Err(code) => vec![self.frame_notification(json!({
                        "v": 1,
                        "op": "failure",
                        "action": "page",
                        "id": row_id,
                        "error": code,
                    }))],
                }
            }
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "page",
                "id": row_id,
                "error": code,
            }))],
        }
    }

    fn handle_queue(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(
            obj,
            &[
                "v",
                "op",
                "id",
                "unarchive",
                "quickReply",
                "text",
                "now",
                "token",
                "attachments",
                "terminalRefs",
                "hostMentions",
            ],
        )
        .is_err()
        {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(token) = parse_u32_opt(obj.get("token")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some(now) = obj.get("now").and_then(Value::as_bool) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": "invalid_now" })),
            ];
        };
        let quick_reply = match obj.get("quickReply") {
            None => false,
            Some(Value::Bool(true)) if now => true,
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let unarchive = match obj.get("unarchive") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(_) => {
                return vec![self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": INVALID_REQUEST }),
                )];
            }
        };
        let msg = match parse_live_message(obj) {
            Ok(parsed) => parsed,
            Err(code) => {
                return vec![
                    self.frame_notification(json!({ "v": 1, "op": "error", "error": code })),
                ];
            }
        };
        let Some(session_id) = self.require_writable_bound_session(row_id, unarchive) else {
            let code = if self.rows.contains_key(&row_id) {
                SESSION_CLOSED
            } else {
                SESSION_NOT_STARTED
            };
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "queue",
                "id": row_id,
                "token": token,
                "error": code,
            }))];
        };
        let attachment_project = match self.resolve_session_attachment_project(&session_id) {
            Ok(p) => p,
            Err(code) if !msg.attachments.is_empty() => {
                return vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "queue",
                    "id": row_id,
                    "token": token,
                    "error": code,
                }))];
            }
            Err(_) => None,
        };
        let staged = match stage_remote_attachments(
            &msg.attachments,
            attachment_project.as_deref(),
            self.host_platform,
            msg.text.len(),
            &mut |method, params, bytes| self.request_with_source(method, params, bytes),
        ) {
            Ok(s) => s,
            Err(code) => {
                return vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "queue",
                    "id": row_id,
                    "token": token,
                    "error": code,
                }))];
            }
        };
        let content = build_user_content(&msg.text, &msg.terminal_refs, &staged);
        let mut params = json!({
            "sessionId": session_id,
            "content": content,
        });
        if unarchive {
            params["unarchive"] = Value::Bool(true);
        }
        match self.rpc_request("sessions.queue", params, None) {
            Ok(res) => {
                let item_id = res.get("itemId").and_then(Value::as_str).map(str::to_owned);
                let mut queued = json!({
                    "v": 1,
                    "op": "queued",
                    "id": row_id,
                    "token": token,
                });
                if let Some(ref entry) = item_id {
                    queued["entry"] = Value::String(entry.clone());
                }
                let mut out = vec![self.frame_notification(queued)];
                if now && let Some(entry) = item_id {
                    let can_steer = self
                        .rows
                        .get(&row_id)
                        .is_some_and(|b| b.replica.can_steer_queue());
                    if !can_steer {
                        out.push(self.frame_notification(json!({
                            "v": 1,
                            "op": "failure",
                            "action": "sendnow",
                            "id": row_id,
                            "error": "sendnow_failed",
                        })));
                    } else {
                        let mut steer_params = json!({ "sessionId": session_id, "itemId": entry });
                        if quick_reply {
                            steer_params["quickReply"] = Value::Bool(true);
                        }
                        if let Err(code) = self.rpc_request("sessions.steer", steer_params, None) {
                            out.push(self.frame_notification(json!({
                                "v": 1,
                                "op": "failure",
                                "action": "sendnow",
                                "id": row_id,
                                "error": code,
                            })));
                        }
                    }
                }
                out
            }
            Err(code) => {
                release_remote_attachments(&staged, &mut |method, p| {
                    self.rpc_request(method, p, None)
                });
                vec![self.frame_notification(json!({
                    "v": 1,
                    "op": "failure",
                    "action": "queue",
                    "id": row_id,
                    "token": token,
                    "error": code,
                }))]
            }
        }
    }

    fn handle_context(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some((session_id, epoch, eligible)) = self.rows.get(&row_id).and_then(|b| {
            let sid = b.replica.session_id();
            let summary = self.sessions.get(sid)?;
            Some((
                sid.to_owned(),
                b.replica.epoch(),
                b.replica
                    .can_read_context(&summary.origin, &summary.agent_id),
            ))
        }) else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "context",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        if !eligible {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "context",
                "id": row_id,
                "epoch": epoch,
                "failed": true,
            }))];
        }
        let failed = self
            .rpc_request("sessions.context", json!({ "sessionId": session_id }), None)
            .is_err();
        vec![self.frame_notification(json!({
            "v": 1,
            "op": "context",
            "id": row_id,
            "epoch": epoch,
            "failed": failed,
        }))]
    }

    fn handle_requests(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "token", "older", "refresh"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        if obj.contains_key("older") && obj.contains_key("refresh") {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(token) = parse_u32_opt(obj.get("token")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let older = match obj.get("older") {
            None => None,
            Some(v) => match parse_u32_opt(Some(v)) {
                Some(n) => Some(n),
                None => {
                    return vec![self.frame_notification(
                        json!({ "v": 1, "op": "error", "error": INVALID_TOKEN }),
                    )];
                }
            },
        };
        let refresh = match obj.get("refresh") {
            None => None,
            Some(v) => match parse_u32_opt(Some(v)) {
                Some(n) => Some(n),
                None => {
                    return vec![self.frame_notification(
                        json!({ "v": 1, "op": "error", "error": INVALID_TOKEN }),
                    )];
                }
            },
        };
        let Some((session_id, epoch, visible_prompts, running)) =
            self.rows.get(&row_id).and_then(|b| {
                let sid = b.replica.session_id();
                self.sessions.get(sid)?;
                Some((
                    sid.to_owned(),
                    b.replica.epoch(),
                    b.replica.visible_user_prompt_prefixes(),
                    b.replica.is_running(),
                ))
            })
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "requests",
                "id": row_id,
                "token": token,
                "error": SESSION_NOT_STARTED,
            }))];
        };

        let mut pages = self
            .rows
            .get_mut(&row_id)
            .map(|b| std::mem::take(&mut b.request_pages))
            .unwrap_or_default();
        let page = pages.read(
            &session_id,
            token,
            older,
            refresh,
            &visible_prompts,
            running,
            &mut |method, params| self.rpc_request(method, params, None),
        );
        if let Some(binding) = self.rows.get_mut(&row_id)
            && binding.replica.epoch() == epoch
            && binding.replica.session_id() == session_id
        {
            binding.request_pages = pages;
        }

        vec![self.frame_notification(json!({
            "v": 1,
            "op": "requests",
            "id": row_id,
            "epoch": epoch,
            "token": token,
            "page": page.unwrap_or(Value::Null),
        }))]
    }

    fn resolve_session_attachment_project(
        &self,
        session_id: &str,
    ) -> Result<Option<String>, &'static str> {
        let session = self.sessions.get(session_id).ok_or(SESSION_CLOSED)?;
        if session.scratch {
            return Ok(None);
        }
        let tracked = self
            .projects
            .resolve_active(&session.host_project_path, self.host_platform)?;
        Ok(Some(tracked.path.clone()))
    }

    fn handle_unqueue(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "entry"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(entry) = obj.get("entry").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        if parse_entry_id_str(entry).is_err() {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }
        let Some(session_id) = self
            .rows
            .get(&row_id)
            .map(|b| b.replica.session_id().to_owned())
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "unqueue",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        match self.rpc_request(
            "sessions.unqueue",
            json!({ "sessionId": session_id, "itemId": entry, "holdForUndo": true }),
            None,
        ) {
            Ok(_) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "removed",
                "id": row_id,
                "entry": entry,
            }))],
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "unqueue",
                "id": row_id,
                "entry": entry,
                "error": code,
            }))],
        }
    }

    fn handle_send_now(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "entry"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(entry) = obj.get("entry").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        };
        if parse_entry_id_str(entry).is_err() {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_REQUEST })),
            ];
        }
        let Some(session_id) = self
            .rows
            .get(&row_id)
            .map(|b| b.replica.session_id().to_owned())
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "sendnow",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        match self.rpc_request(
            "sessions.sendNow",
            json!({ "sessionId": session_id, "itemId": entry }),
            None,
        ) {
            Ok(_) => Vec::new(),
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "sendnow",
                "id": row_id,
                "entry": entry,
                "error": code,
            }))],
        }
    }

    fn handle_resume_queue(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(session_id) = self
            .rows
            .get(&row_id)
            .map(|b| b.replica.session_id().to_owned())
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "resume",
                "id": row_id,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        match self.rpc_request(
            "sessions.resumeQueue",
            json!({ "sessionId": session_id }),
            None,
        ) {
            Ok(_) => Vec::new(),
            Err(code) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "resume",
                "id": row_id,
                "error": code,
            }))],
        }
    }

    fn handle_thread_media(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "token", "source"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(token) = parse_u32_opt(obj.get("token")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some((session_id, epoch)) = self
            .rows
            .get(&row_id)
            .map(|b| (b.replica.session_id().to_owned(), b.replica.epoch()))
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": "threadmedia",
                "id": row_id,
                "token": token,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        let Some(source) = obj.get("source").and_then(Value::as_object) else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "threadmedia",
                "id": row_id,
                "epoch": epoch,
                "token": token,
                "result": { "status": "failed" },
            }))];
        };
        if source.get("kind").and_then(Value::as_str) != Some("file") {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "threadmedia",
                "id": row_id,
                "epoch": epoch,
                "token": token,
                "result": { "status": "forbidden" },
            }))];
        }
        let Some(rel_path) = source.get("path").and_then(Value::as_str) else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "threadmedia",
                "id": row_id,
                "epoch": epoch,
                "token": token,
                "result": { "status": "failed" },
            }))];
        };
        if !is_safe_relative_path(rel_path) {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "threadmedia",
                "id": row_id,
                "epoch": epoch,
                "token": token,
                "result": { "status": "forbidden" },
            }))];
        }
        let result = match self.rpc_request(
            "media.read",
            json!({ "sessionId": session_id, "path": rel_path }),
            None,
        ) {
            Ok(val) => match val.get("kind").and_then(Value::as_str) {
                Some("forbidden") => json!({ "status": "forbidden" }),
                Some("not_found") => json!({ "status": "missing" }),
                Some("too_large") => json!({ "status": "too_large" }),
                _ => json!({ "status": "failed" }),
            },
            Err(OPERATION_RESTRICTED) => json!({ "status": "forbidden" }),
            Err(_) => json!({ "status": "failed" }),
        };
        vec![self.frame_notification(json!({
            "v": 1,
            "op": "threadmedia",
            "id": row_id,
            "epoch": epoch,
            "token": token,
            "result": result,
        }))]
    }

    fn handle_side_command(
        &mut self,
        row_id: usize,
        op: &str,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        let Some(token) = parse_u32_opt(obj.get("token")) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        let Some((session_id, epoch)) = self
            .rows
            .get(&row_id)
            .map(|b| (b.replica.session_id().to_owned(), b.replica.epoch()))
        else {
            return vec![self.frame_notification(json!({
                "v": 1,
                "op": "failure",
                "action": op,
                "id": row_id,
                "token": token,
                "error": SESSION_NOT_STARTED,
            }))];
        };
        let rpc_res = match op {
            "sideask" => {
                let Some(question) = obj.get("question").and_then(Value::as_str) else {
                    return vec![self.frame_notification(json!({
                        "v": 1, "op": "sideack", "id": row_id, "epoch": epoch, "token": token, "ok": false,
                    }))];
                };
                if question.is_empty() || question.len() > MAX_PROMPT_BYTES {
                    return vec![self.frame_notification(json!({
                        "v": 1, "op": "sideack", "id": row_id, "epoch": epoch, "token": token, "ok": false,
                    }))];
                }
                let mut params = json!({ "sessionId": session_id, "question": question });
                if let Some(quote) = obj.get("quote").and_then(Value::as_str) {
                    params["quote"] = Value::String(quote.to_owned());
                }
                self.rpc_request("sessions.sideAsk", params, None)
            }
            "sidestop" => self.rpc_request(
                "sessions.sideStop",
                json!({ "sessionId": session_id }),
                None,
            ),
            "sideunqueue" => {
                let Some(entry) = obj.get("entry").and_then(Value::as_str) else {
                    return vec![self.frame_notification(json!({
                        "v": 1, "op": "sideack", "id": row_id, "epoch": epoch, "token": token, "ok": false,
                    }))];
                };
                if parse_entry_id_str(entry).is_err() {
                    return vec![self.frame_notification(json!({
                        "v": 1, "op": "sideack", "id": row_id, "epoch": epoch, "token": token, "ok": false,
                    }))];
                }
                self.rpc_request(
                    "sessions.sideUnqueue",
                    json!({ "sessionId": session_id, "itemId": entry }),
                    None,
                )
            }
            "sideclear" => self.rpc_request(
                "sessions.sideClear",
                json!({ "sessionId": session_id }),
                None,
            ),
            _ => Err(UNSUPPORTED_OP),
        };
        vec![self.frame_notification(json!({
            "v": 1,
            "op": "sideack",
            "id": row_id,
            "epoch": epoch,
            "token": token,
            "ok": rpc_res.is_ok(),
        }))]
    }

    fn handle_service(
        &mut self,
        row_id: usize,
        obj: &Map<String, Value>,
    ) -> Vec<WorkspaceNotification> {
        if check_allowed_keys(obj, &["v", "op", "id", "service", "token", "data"]).is_err() {
            return vec![
                self.frame_notification(
                    json!({ "v": 1, "op": "error", "error": UNEXPECTED_FIELD }),
                ),
            ];
        }
        let Some(service) = obj.get("service").and_then(Value::as_str) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": UNSUPPORTED_OP })),
            ];
        };
        let Some(token) = parse_u32_opt(obj.get("token")).filter(|&t| t > 0) else {
            return vec![
                self.frame_notification(json!({ "v": 1, "op": "error", "error": INVALID_TOKEN })),
            ];
        };
        if !is_allowed_remote_service(service) {
            return vec![self.service_error_frame(row_id, service, token, OPERATION_RESTRICTED)];
        }
        let Some(data) = obj.get("data").and_then(Value::as_object) else {
            return vec![self.service_error_frame(row_id, service, token, INVALID_REQUEST)];
        };
        let Some(action) = data.get("action").and_then(Value::as_str) else {
            return vec![self.service_error_frame(row_id, service, token, INVALID_REQUEST)];
        };

        let result = match service {
            "projects" => self.handle_projects_service(row_id, action, data),
            "sessions" => self.handle_sessions_service(row_id, action, data),
            "files" => self.handle_files_service(row_id, action, data),
            "git" => self.handle_git_service(action, data),
            "search" => self.handle_search_service(action, data),
            "terminal" => self.handle_terminal_service(row_id, action, data),
            _ => Err(UNSUPPORTED_OP),
        };

        match result {
            Ok(reply_data) => vec![self.frame_notification(json!({
                "v": 1,
                "op": "service",
                "id": row_id,
                "service": service,
                "token": token,
                "data": reply_data,
            }))],
            Err(code) => vec![self.service_error_frame(row_id, service, token, code)],
        }
    }

    fn service_error_frame(
        &self,
        row_id: usize,
        service: &str,
        token: u32,
        code: &'static str,
    ) -> WorkspaceNotification {
        self.frame_notification(json!({
            "v": 1,
            "op": "service",
            "id": row_id,
            "service": service,
            "token": token,
            "error": code,
        }))
    }

    fn handle_projects_service(
        &mut self,
        row_id: usize,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        if row_id != 0 {
            return Err(INVALID_REQUEST);
        }
        match action {
            "pin" => {
                check_allowed_keys(data, &["action", "handle", "pinned"])?;
                let handle = require_handle(data.get("handle"))?;
                let pinned = data
                    .get("pinned")
                    .and_then(Value::as_bool)
                    .ok_or(INVALID_REQUEST)?;
                let target_path = self
                    .projects
                    .by_handle(handle)
                    .ok_or(PROJECT_UNAVAILABLE)?
                    .path
                    .clone();
                let _ = self.rpc_request(
                    "projects.pin",
                    json!({ "path": target_path, "pinned": pinned }),
                    None,
                )?;
                let listed = self.rpc_request("projects.list", Value::Null, None)?;
                if let Some(arr) = listed.as_array() {
                    for item in arr {
                        if item
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|p| self.host_platform.same_path(p, &target_path))
                            && let Some(updated) = self.projects.track_raw(item, self.host_platform)
                        {
                            return Ok(json!({
                                "action": "pin",
                                "project": updated.to_wire_value(),
                            }));
                        }
                    }
                }
                let entry = self
                    .projects
                    .by_handle_mut(handle)
                    .ok_or(PROJECT_UNAVAILABLE)?;
                if !pinned {
                    entry.pinned_at = None;
                }
                Ok(json!({
                    "action": "pin",
                    "project": entry.to_wire_value(),
                }))
            }
            "archive" | "remove" => {
                check_allowed_keys(data, &["action", "handle"])?;
                let handle = require_handle(data.get("handle"))?;
                let target_path = self
                    .projects
                    .by_handle(handle)
                    .ok_or(PROJECT_UNAVAILABLE)?
                    .path
                    .clone();
                let method = if action == "archive" {
                    "projects.archive"
                } else {
                    "projects.remove"
                };
                let _ = self.rpc_request(method, json!({ "path": target_path }), None)?;
                let key = self.host_platform.normalize_path_key(&target_path);
                let _ = self.projects.remove_by_key(&key);
                let field = if action == "archive" {
                    "archivedPath"
                } else {
                    "removedPath"
                };
                Ok(json!({ "action": action, field: target_path }))
            }
            "rename" => {
                check_allowed_keys(data, &["action", "handle", "name"])?;
                let handle = require_handle(data.get("handle"))?;
                let name = data
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                if name.trim().is_empty()
                    || utf16_len(name) > 200
                    || name.chars().any(char::is_control)
                {
                    return Err(INVALID_REQUEST);
                }
                let target_path = self
                    .projects
                    .by_handle(handle)
                    .ok_or(PROJECT_UNAVAILABLE)?
                    .path
                    .clone();
                let _ = self.rpc_request(
                    "projects.rename",
                    json!({ "path": target_path, "name": name.trim() }),
                    None,
                )?;
                let entry = self
                    .projects
                    .by_handle_mut(handle)
                    .ok_or(PROJECT_UNAVAILABLE)?;
                entry.name = sanitize_host_text(name.trim(), &target_path);
                Ok(json!({ "action": "rename", "project": entry.to_wire_value() }))
            }
            "browseRoots" => self.handle_browse_roots(data),
            "browseDir" => self.handle_browse_dir(data),
            "browsePath" => self.handle_browse_path(data),
            "chooseFolder" => self.handle_choose_folder(data),
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn handle_browse_roots(&mut self, data: &Map<String, Value>) -> Result<Value, &'static str> {
        check_allowed_keys(data, &["action"])?;
        let response = self.rpc_request("fs.roots", Value::Null, None)?;
        let raw_roots = response
            .get("roots")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
        self.browse.clear();

        let mut seen: HashMap<String, String> = HashMap::new();
        let mut roots: Vec<Value> = Vec::new();
        for entry in raw_roots {
            if roots.len() >= MAX_BROWSE_ROOTS {
                break;
            }
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(raw_path) = obj.get("path").and_then(Value::as_str) else {
                continue;
            };
            if self.host_platform.validate_project_path(raw_path).is_err() {
                continue;
            }
            let key = self.host_platform.normalize_path_key(raw_path);
            if seen.contains_key(&key) {
                continue;
            }
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| ALLOWED_ROOT_KINDS.contains(k))
                .unwrap_or("root");
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(|s| sanitize_host_text(s, raw_path))
                .unwrap_or_else(|| sanitize_host_text(raw_path, raw_path));
            let handle = generate_uuid_v4()?;
            seen.insert(key, handle.clone());
            self.browse.roots.insert(
                handle.clone(),
                BrowseTarget {
                    path: raw_path.to_owned(),
                    name: label.clone(),
                },
            );
            roots.push(json!({
                "handle": handle,
                "label": label,
                "path": raw_path,
                "kind": kind,
            }));
        }

        let mut home_handle: Option<String> = None;
        if let Some(home) = response.get("home").and_then(Value::as_str)
            && self.host_platform.validate_project_path(home).is_ok()
        {
            let key = self.host_platform.normalize_path_key(home);
            if let Some(existing) = seen.get(&key) {
                home_handle = Some(existing.clone());
            } else if roots.len() < MAX_BROWSE_ROOTS {
                let handle = generate_uuid_v4()?;
                let label = sanitize_host_text("Home", home);
                self.browse.roots.insert(
                    handle.clone(),
                    BrowseTarget {
                        path: home.to_owned(),
                        name: label.clone(),
                    },
                );
                roots.insert(
                    0,
                    json!({
                        "handle": handle,
                        "label": label,
                        "path": home,
                        "kind": "home",
                    }),
                );
                home_handle = Some(handle);
            }
        }
        if home_handle.is_none() {
            home_handle = roots
                .first()
                .and_then(|r| r.get("handle").and_then(Value::as_str))
                .map(str::to_owned);
        }

        Ok(json!({
            "action": "browseRoots",
            "roots": roots,
            "homeHandle": home_handle,
        }))
    }

    fn handle_browse_dir(&mut self, data: &Map<String, Value>) -> Result<Value, &'static str> {
        check_allowed_keys(data, &["action", "handle"])?;
        let handle = require_handle(data.get("handle"))?;
        let target = self
            .browse
            .lookup(handle)
            .ok_or(PROJECT_UNAVAILABLE)?
            .clone();
        self.list_remote_directory(&target.path, &target.name)
    }

    fn handle_browse_path(&mut self, data: &Map<String, Value>) -> Result<Value, &'static str> {
        check_allowed_keys(data, &["action", "path"])?;
        let raw_path = data
            .get("path")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if raw_path.contains('\0')
            || raw_path.chars().any(char::is_control)
            || self.host_platform.validate_project_path(raw_path).is_err()
        {
            return Err(INVALID_REQUEST);
        }
        self.list_remote_directory(raw_path, raw_path)
    }

    fn list_remote_directory(
        &mut self,
        target_path: &str,
        name: &str,
    ) -> Result<Value, &'static str> {
        let response = self.rpc_request(
            "fs.listDir",
            json!({
                "path": target_path,
                "includeHidden": false,
                "limit": MAX_BROWSE_DIRS,
            }),
            None,
        )?;
        let raw_entries = response
            .get("entries")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
        let current_path = response
            .get("path")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        self.host_platform
            .validate_project_path(current_path)
            .map_err(|_| REQUEST_FAILED)?;

        let mut parent_val = Value::Null;
        let mut parent_target: Option<(String, BrowseTarget)> = None;
        if let Some(parent_path) = response.get("parent").and_then(Value::as_str)
            && !parent_path.is_empty()
            && self
                .host_platform
                .validate_project_path(parent_path)
                .is_ok()
            && !self.host_platform.same_path(parent_path, current_path)
        {
            let handle = generate_uuid_v4()?;
            parent_val = json!({ "handle": handle, "path": parent_path });
            parent_target = Some((
                handle,
                BrowseTarget {
                    path: parent_path.to_owned(),
                    name: parent_path.to_owned(),
                },
            ));
        }

        let current_handle = generate_uuid_v4()?;
        let mut next_entries: HashMap<String, BrowseTarget> = HashMap::new();
        let mut seen = HashSet::new();
        let mut entries: Vec<Value> = Vec::new();
        let mut truncated = response.get("truncated").and_then(Value::as_bool) == Some(true);

        for item in raw_entries {
            let Some(obj) = item.as_object() else {
                continue;
            };
            // Expose only readable directories; never files or symlinks.
            if obj.get("kind").and_then(Value::as_str) != Some("dir")
                || obj.get("readable").and_then(Value::as_bool) == Some(false)
            {
                continue;
            }
            let Some(dir_name) = obj.get("name").and_then(Value::as_str) else {
                continue;
            };
            if dir_name.is_empty()
                || dir_name == "."
                || dir_name == ".."
                || dir_name.contains('/')
                || dir_name.contains('\\')
                || dir_name.chars().any(char::is_control)
                || utf16_len(dir_name) > MAX_LABEL_CHARS
            {
                continue;
            }
            let Some(entry_path) = obj.get("path").and_then(Value::as_str) else {
                continue;
            };
            if self
                .host_platform
                .validate_project_path(entry_path)
                .is_err()
            {
                continue;
            }
            let key = self.host_platform.normalize_path_key(entry_path);
            if !seen.insert(key) {
                continue;
            }
            if entries.len() >= MAX_BROWSE_DIRS {
                truncated = true;
                break;
            }
            let handle = generate_uuid_v4()?;
            next_entries.insert(
                handle.clone(),
                BrowseTarget {
                    path: entry_path.to_owned(),
                    name: dir_name.to_owned(),
                },
            );
            entries.push(json!({
                "handle": handle,
                "name": dir_name,
                "path": entry_path,
            }));
        }

        self.browse.entries = next_entries;
        self.browse.current = Some((
            current_handle.clone(),
            BrowseTarget {
                path: current_path.to_owned(),
                name: name.to_owned(),
            },
        ));
        self.browse.parent = parent_target;

        Ok(json!({
            "action": "browseDir",
            "current": { "handle": current_handle, "path": current_path },
            "parent": parent_val,
            "entries": entries,
            "truncated": truncated,
        }))
    }

    fn handle_choose_folder(&mut self, data: &Map<String, Value>) -> Result<Value, &'static str> {
        check_allowed_keys(data, &["action", "handle"])?;
        let handle = require_handle(data.get("handle"))?;
        let target = self
            .browse
            .lookup(handle)
            .ok_or(PROJECT_UNAVAILABLE)?
            .clone();
        let added = self.rpc_request("projects.add", json!({ "path": target.path }), None)?;
        let returned_path = added.get("path").and_then(Value::as_str).ok_or(CONFLICT)?;
        let archived = added.get("archivedAt").is_some_and(|v| !v.is_null());
        if archived || !self.host_platform.same_path(returned_path, &target.path) {
            return Err(CONFLICT);
        }
        let tracked = self
            .projects
            .track_raw(&added, self.host_platform)
            .ok_or(CONFLICT)?;
        self.browse.clear();
        Ok(json!({
            "action": "chooseFolder",
            "project": tracked.to_wire_value(),
        }))
    }

    fn handle_sessions_service(
        &mut self,
        row_id: usize,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        match action {
            "rename" => {
                check_allowed_keys(data, &["action", "handle", "title"])?;
                let handle = require_handle(data.get("handle"))?;
                let session_id = self.resolve_session_handle_for_row(row_id, handle)?;
                let title = match data.get("title") {
                    Some(Value::Null) => Value::Null,
                    Some(Value::String(s))
                        if utf16_len(s) <= 200 && !s.chars().any(char::is_control) =>
                    {
                        Value::String(s.clone())
                    }
                    _ => return Err(INVALID_REQUEST),
                };
                let _ = self.rpc_request(
                    "sessions.rename",
                    json!({ "sessionId": session_id, "title": title }),
                    None,
                )?;
                if let Some(s) = self.sessions.by_id.get_mut(&session_id) {
                    s.title = title.as_str().map(str::to_owned);
                }
                Ok(json!({ "action": "rename", "ok": true }))
            }
            "pin" => {
                check_allowed_keys(data, &["action", "handle", "pinned", "scope"])?;
                let handle = require_handle(data.get("handle"))?;
                let session_id = self.resolve_session_handle_for_row(row_id, handle)?;
                let pinned = data
                    .get("pinned")
                    .and_then(Value::as_bool)
                    .ok_or(INVALID_REQUEST)?;
                let mut params = json!({ "sessionId": session_id, "pinned": pinned });
                if let Some(scope) = data.get("scope") {
                    let s = scope.as_str().ok_or(INVALID_REQUEST)?;
                    if !matches!(s, "global" | "project") {
                        return Err(INVALID_REQUEST);
                    }
                    params["scope"] = Value::String(s.to_owned());
                }
                let _ = self.rpc_request("sessions.pin", params, None)?;
                Ok(json!({ "action": "pin", "ok": true }))
            }
            "markUnread" => {
                check_allowed_keys(data, &["action", "handle", "unread"])?;
                let handle = require_handle(data.get("handle"))?;
                let session_id = self.resolve_session_handle_for_row(row_id, handle)?;
                let unread = data
                    .get("unread")
                    .and_then(Value::as_bool)
                    .ok_or(INVALID_REQUEST)?;
                let _ = self.rpc_request(
                    "sessions.markUnread",
                    json!({ "sessionId": session_id, "unread": unread }),
                    None,
                )?;
                Ok(json!({ "action": "markUnread", "ok": true }))
            }
            "archive" | "delete" => {
                check_allowed_keys(data, &["action", "handle"])?;
                let handle = require_handle(data.get("handle"))?;
                let session_id = self.resolve_session_handle_for_row(row_id, handle)?;
                let method = if action == "archive" {
                    "sessions.archive"
                } else {
                    "sessions.delete"
                };
                let _ = self.rpc_request(method, json!({ "sessionId": session_id }), None)?;
                self.sessions.remove(&session_id);
                self.rows
                    .retain(|_, b| b.replica.session_id() != session_id);
                self.maybe_unwatch_session(&session_id);
                let _ = self.sync_shown_sessions();
                Ok(json!({ "action": action, "ok": true }))
            }
            "archives" => {
                check_allowed_keys(data, &["action", "limit", "cursor", "includeDescendants"])?;
                let limit = match data.get("limit") {
                    None => 100,
                    Some(v) => {
                        let n = json_i64_opt(Some(v)).ok_or(INVALID_REQUEST)?;
                        if !(1..=500).contains(&n) {
                            return Err(INVALID_REQUEST);
                        }
                        n
                    }
                };
                let mut params = json!({ "limit": limit });
                if let Some(inc) = data.get("includeDescendants") {
                    params["includeDescendants"] =
                        Value::Bool(inc.as_bool().ok_or(INVALID_REQUEST)?);
                }
                let res = self.rpc_request("sessions.listArchived", params, None)?;
                Ok(json!({ "action": "archives", "archives": res }))
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn resolve_session_handle_for_row(
        &self,
        row_id: usize,
        handle: &str,
    ) -> Result<String, &'static str> {
        let session = self.sessions.by_handle(handle).ok_or(SESSION_CLOSED)?;
        if let Some(bound) = self.rows.get(&row_id)
            && bound.replica.session_id() != session.id
        {
            return Err(INVALID_SESSION_ID);
        }
        if self
            .rows
            .iter()
            .any(|(&other, b)| other != row_id && b.replica.session_id() == session.id)
        {
            return Err(INVALID_SESSION_ID);
        }
        Ok(session.id.clone())
    }

    fn handle_files_service(
        &mut self,
        row_id: usize,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        let project_raw = data
            .get("project")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let project = self
            .projects
            .resolve_active(project_raw, self.host_platform)?
            .path
            .clone();
        match action {
            "upload" | "create" | "rename" | "move" | "copy" | "write" | "saveCopy" | "delete" => {
                self.file_mutation(row_id, &project, action, data)
            }
            "list" => {
                check_allowed_keys(data, &["action", "project"])?;
                if !self.watched_file_projects.contains(&project) {
                    let _ =
                        self.rpc_request("files.watch", json!({ "projectPath": project }), None)?;
                    self.watched_file_projects.insert(project.clone());
                }
                let listed =
                    self.rpc_request("files.list", json!({ "projectPath": project }), None)?;
                Ok(listed)
            }
            "read" | "probe" | "preview" => self.read_remote_file(&project, action, data),
            "unwatch" => {
                check_allowed_keys(data, &["action", "project"])?;
                if self.watched_file_projects.remove(&project) {
                    let _ =
                        self.rpc_request("files.unwatch", json!({ "projectPath": project }), None)?;
                }
                Ok(json!({ "action": "unwatch", "ok": true }))
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn handle_git_service(
        &mut self,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        let project_raw = data
            .get("project")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let project = self
            .projects
            .resolve_active(project_raw, self.host_platform)?
            .path
            .clone();
        match action {
            "status" => {
                check_allowed_keys(data, &["action", "project"])?;
                let status =
                    self.rpc_request("git.status", json!({ "projectPath": project }), None)?;
                self.watched_git_projects.insert(project);
                Ok(project_git_status(&status))
            }
            "changes" => {
                check_allowed_keys(data, &["action", "project"])?;
                let changes =
                    self.rpc_request("git.changes", json!({ "projectPath": project }), None)?;
                Ok(json!({ "action": "changes", "changes": changes }))
            }
            "unwatch" => {
                check_allowed_keys(data, &["action", "project"])?;
                if self.watched_git_projects.remove(&project) {
                    let _ =
                        self.rpc_request("git.unwatch", json!({ "projectPath": project }), None)?;
                }
                Ok(json!({ "action": "unwatch", "ok": true }))
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn handle_search_service(
        &mut self,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        match action {
            "search" => {
                check_allowed_keys(data, &["action", "query", "includeArchived"])?;
                let query = data
                    .get("query")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                if utf16_len(query) > MAX_SEARCH_QUERY_CHARS || query.chars().any(char::is_control)
                {
                    return Err(INVALID_REQUEST);
                }
                let mut params = json!({ "query": query });
                if let Some(inc) = data.get("includeArchived") {
                    params["includeArchived"] = Value::Bool(inc.as_bool().ok_or(INVALID_REQUEST)?);
                }
                self.rpc_request("sessions.search", params, None)
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn handle_terminal_service(
        &mut self,
        row_id: usize,
        action: &str,
        data: &Map<String, Value>,
    ) -> Result<Value, &'static str> {
        if !self.terminal_allowed {
            return Err(OPERATION_RESTRICTED);
        }
        match action {
            "list" => {
                check_allowed_keys(data, &["action", "project"])?;
                let project_raw = data
                    .get("project")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                let project = self
                    .projects
                    .resolve_active(project_raw, self.host_platform)?
                    .path
                    .clone();
                let list = self.terminal_rpc_request(
                    "terminals.list",
                    json!({ "projectPath": project }),
                    None,
                )?;
                Ok(json!({ "action": "list", "terminals": list }))
            }
            "create" => {
                if data.contains_key("command") {
                    return Err(OPERATION_RESTRICTED);
                }
                check_allowed_keys(data, &["action", "project", "cols", "rows", "name"])?;
                let project_raw = data
                    .get("project")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                let project = self
                    .projects
                    .resolve_active(project_raw, self.host_platform)?
                    .path
                    .clone();
                let cols = parse_terminal_dim(data.get("cols"), 80)?;
                let rows = parse_terminal_dim(data.get("rows"), 24)?;
                let mut params = json!({
                    "projectPath": project,
                    "cols": cols,
                    "rows": rows,
                });
                if let Some(session_id) = self.bound_session(row_id) {
                    params["sessionId"] = Value::String(session_id.to_owned());
                }
                if let Some(name) = data.get("name").and_then(Value::as_str) {
                    if utf16_len(name) > MAX_ID_CHARS || name.chars().any(char::is_control) {
                        return Err(INVALID_REQUEST);
                    }
                    params["name"] = Value::String(name.to_owned());
                }
                let created = self.terminal_rpc_request("terminals.create", params, None)?;
                if let Some(term_id) = created.get("id").and_then(Value::as_str)
                    && is_safe_terminal_id(term_id)
                {
                    self.attached_terminals.insert(term_id.to_owned(), row_id);
                }
                Ok(json!({ "action": "create", "terminal": created }))
            }
            "attach" => {
                check_allowed_keys(data, &["action", "terminal", "cols", "rows"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let mut params = json!({ "id": term_id });
                if data.contains_key("cols") {
                    params["cols"] = Value::from(parse_terminal_dim(data.get("cols"), 80)?);
                }
                if data.contains_key("rows") {
                    params["rows"] = Value::from(parse_terminal_dim(data.get("rows"), 24)?);
                }
                let res = self.terminal_rpc_request("terminals.attach", params, None)?;
                self.attached_terminals.insert(term_id.to_owned(), row_id);
                Ok(
                    json!({ "action": "attach", "terminal": term_id, "replay": res.get("replay").cloned().unwrap_or(Value::String(String::new())) }),
                )
            }
            "detach" => {
                check_allowed_keys(data, &["action", "terminal"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let _ =
                    self.terminal_rpc_request("terminals.detach", json!({ "id": term_id }), None)?;
                self.attached_terminals.remove(term_id);
                Ok(json!({ "action": "detach", "ok": true }))
            }
            "input" => {
                check_allowed_keys(data, &["action", "terminal", "data"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let input = data
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                if input.len() > MAX_TERMINAL_INPUT_BYTES {
                    return Err(INVALID_REQUEST);
                }
                let _ = self.terminal_rpc_request(
                    "terminals.input",
                    json!({ "id": term_id, "data": input }),
                    None,
                )?;
                Ok(json!({ "action": "input", "ok": true }))
            }
            "resize" => {
                check_allowed_keys(data, &["action", "terminal", "cols", "rows"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let cols = parse_terminal_dim(data.get("cols"), 80)?;
                let rows = parse_terminal_dim(data.get("rows"), 24)?;
                let _ = self.terminal_rpc_request(
                    "terminals.resize",
                    json!({ "id": term_id, "cols": cols, "rows": rows }),
                    None,
                )?;
                Ok(json!({ "action": "resize", "ok": true }))
            }
            "ack" => {
                check_allowed_keys(data, &["action", "terminal", "bytes"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let bytes = json_u64_opt(data.get("bytes")).ok_or(INVALID_REQUEST)?;
                let _ = self.terminal_rpc_request(
                    "terminals.ack",
                    json!({ "id": term_id, "bytes": bytes }),
                    None,
                )?;
                Ok(json!({ "action": "ack", "ok": true }))
            }
            "kill" => {
                check_allowed_keys(data, &["action", "terminal"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let _ =
                    self.terminal_rpc_request("terminals.kill", json!({ "id": term_id }), None)?;
                self.attached_terminals.remove(term_id);
                Ok(json!({ "action": "kill", "ok": true }))
            }
            "restart" => {
                check_allowed_keys(data, &["action", "terminal"])?;
                let term_id = require_terminal_id(data.get("terminal"))?;
                let _ =
                    self.terminal_rpc_request("terminals.restart", json!({ "id": term_id }), None)?;
                Ok(json!({ "action": "restart", "ok": true }))
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    fn require_writable_bound_session(&self, row_id: usize, unarchive: bool) -> Option<String> {
        let binding = self.rows.get(&row_id)?;
        let sid = binding.replica.session_id();
        let session = self.sessions.get(sid)?;
        if session.archived_at.is_some() && !unarchive {
            return None;
        }
        Some(sid.to_owned())
    }

    fn maybe_unwatch_session(&mut self, session_id: &str) {
        let still_bound = self
            .rows
            .values()
            .any(|b| b.replica.session_id() == session_id);
        if !still_bound && self.watched_sessions.remove(session_id) {
            let _ = self.rpc_request("sessions.unwatch", json!({ "sessionId": session_id }), None);
        }
    }

    fn sync_shown_sessions(&mut self) -> Result<(), &'static str> {
        let session_ids: Vec<String> = if self.visible {
            let mut ids: Vec<String> = self
                .rows
                .values()
                .map(|b| b.replica.session_id().to_owned())
                .collect();
            ids.sort();
            ids.dedup();
            ids
        } else {
            Vec::new()
        };
        if session_ids.is_empty() && !self.shown_sessions {
            return Ok(());
        }
        let _ = self.rpc_request(
            "sessions.show",
            json!({
                "sessionIds": session_ids,
                "focused": self.visible && !session_ids.is_empty(),
            }),
            None,
        )?;
        Ok(())
    }

    /// Processes a validated inbound `HostEvent` on this open workspace.
    fn on_host_event(&mut self, event: &Value) -> Vec<WorkspaceNotification> {
        if !self.is_open() {
            return Vec::new();
        }
        let Some(obj) = event.as_object() else {
            return Vec::new();
        };
        let Some(ev_type) = obj.get("type").and_then(Value::as_str) else {
            return Vec::new();
        };
        if ev_type.is_empty() || ev_type == "browser.call" || ev_type.starts_with("terminal.") {
            return Vec::new();
        }
        match ev_type {
            "host.load" => {
                if let Some(load_val) = obj.get("load")
                    && let Some(load) = validate_host_load(load_val)
                {
                    return vec![WorkspaceNotification::HostLoad {
                        workspace_id: self.workspace_id.clone(),
                        generation: self.workspace_generation,
                        load,
                    }];
                }
                Vec::new()
            }
            "files.changed" => {
                let Some(project) = obj.get("projectPath").and_then(Value::as_str) else {
                    return Vec::new();
                };
                if !self.watched_file_projects.contains(project)
                    || self
                        .projects
                        .resolve_active(project, self.host_platform)
                        .is_err()
                {
                    return Vec::new();
                }
                let owner = self
                    .rows
                    .iter()
                    .find_map(|(&row, binding)| {
                        let session = self.sessions.get(binding.replica.session_id())?;
                        (session.host_project_path == project).then_some(row)
                    })
                    .or_else(|| {
                        self.drafts.iter().find_map(|(&row, draft)| {
                            (draft.project.as_deref() == Some(project)).then_some(row)
                        })
                    });
                vec![self.frame_notification(json!({
                    "v":1,"op":"service","service":"files","id":owner.unwrap_or(0),"token":0,
                    "data":{"event":"changed","project":project}
                }))]
            }
            "projects.changed" => {
                if let Some(arr) = obj.get("projects").and_then(Value::as_array) {
                    self.projects.revoke_archived(arr, self.host_platform);
                }
                Vec::new()
            }
            "agent.status" => {
                if let Some(status) = obj.get("status")
                    && self.agents.update_status(status)
                {
                    if let Some(id) = status.get("id").and_then(Value::as_str)
                        && !self.agents.is_usable(id)
                    {
                        self.drafts.retain(|_, d| d.agent_id != id);
                    }
                    return vec![self.frame_notification(json!({
                        "v": 1,
                        "op": "agents",
                        "agents": self.agents.projected_wire_list(),
                    }))];
                }
                Vec::new()
            }
            "agent.removed" => {
                if let Some(agent_id) = obj.get("agentId").and_then(Value::as_str)
                    && self.agents.remove(agent_id)
                {
                    self.drafts.retain(|_, d| d.agent_id != agent_id);
                    return vec![self.frame_notification(json!({
                        "v": 1,
                        "op": "agents",
                        "agents": self.agents.projected_wire_list(),
                    }))];
                }
                Vec::new()
            }
            "session.summary" => {
                if let Some(summary) = obj.get("summary")
                    && let Some(tracked) = self.sessions.track_raw(summary, self.host_platform)
                {
                    return vec![self.frame_notification(json!({
                        "v": 1,
                        "op": "summary",
                        "session": tracked.to_wire_value(),
                    }))];
                }
                Vec::new()
            }
            "session.removed" => {
                if let Some(session_id) = obj.get("sessionId").and_then(Value::as_str)
                    && parse_entry_id_str(session_id).is_ok()
                    && self.sessions.remove(session_id).is_some()
                {
                    self.rows
                        .retain(|_, b| b.replica.session_id() != session_id);
                    self.watched_sessions.remove(session_id);
                    return vec![self.frame_notification(json!({
                        "v": 1,
                        "op": "service",
                        "service": "sessions",
                        "id": 0,
                        "token": 0,
                        "data": { "event": "removed", "key": session_id },
                    }))];
                }
                Vec::new()
            }
            "session.patches" => {
                let Some(batch) = obj.get("batch").and_then(Value::as_object) else {
                    return Vec::new();
                };
                let Some(session_id) = batch.get("sessionId").and_then(Value::as_str) else {
                    return Vec::new();
                };
                let Some(row_id) = self
                    .rows
                    .iter()
                    .find(|(_, b)| b.replica.session_id() == session_id)
                    .map(|(&rid, _)| rid)
                else {
                    return Vec::new();
                };
                let title = self.sessions.get(session_id).and_then(|s| s.title.clone());
                let apply_res = match self.rows.get_mut(&row_id) {
                    Some(binding) => binding.replica.apply_patch_batch(batch, title.as_deref()),
                    None => return Vec::new(),
                };
                match apply_res {
                    PatchApplyResult::Frame(frame) => vec![self.frame_notification(frame)],
                    PatchApplyResult::NoChange => Vec::new(),
                    PatchApplyResult::NeedsResync => {
                        let from = self
                            .rows
                            .get(&row_id)
                            .and_then(|b| b.replica.older())
                            .unwrap_or(0);
                        match self.rpc_request(
                            "sessions.snapshot",
                            json!({ "sessionId": session_id, "from": from }),
                            None,
                        ) {
                            Ok(snap) => {
                                let reset = match self.rows.get_mut(&row_id) {
                                    Some(binding) => {
                                        binding.replica.reset_from_snapshot(&snap, title.as_deref())
                                    }
                                    None => return Vec::new(),
                                };
                                match reset {
                                    Ok(frame) => vec![self.frame_notification(frame)],
                                    Err(_) => vec![self.frame_notification(json!({
                                        "v": 1,
                                        "op": "error",
                                        "id": row_id,
                                        "error": "snapshot_failed",
                                    }))],
                                }
                            }
                            Err(_) => vec![self.frame_notification(json!({
                                "v": 1,
                                "op": "error",
                                "id": row_id,
                                "error": "snapshot_failed",
                            }))],
                        }
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    fn on_terminal_event(&mut self, event: &Value) -> Vec<WorkspaceNotification> {
        if !self.is_open() || !self.terminal_allowed {
            return Vec::new();
        }
        let Some((term_id, sanitized)) = validate_terminal_event(event) else {
            return Vec::new();
        };
        let Some(&row_id) = self.attached_terminals.get(&term_id) else {
            return Vec::new();
        };
        if sanitized.get("type").and_then(Value::as_str) == Some("terminal.removed") {
            self.attached_terminals.remove(&term_id);
        }
        vec![self.frame_notification(json!({
            "v": 1,
            "op": "service",
            "id": row_id,
            "service": "terminal",
            "token": 0,
            "data": sanitized,
        }))]
    }

    fn on_terminal_access_changed(&mut self, allowed: bool) {
        self.terminal_allowed = allowed;
        if !allowed {
            self.attached_terminals.clear();
        }
    }

    fn on_terminals_restarted(&mut self, ids: &[String]) {
        if !self.terminal_allowed {
            return;
        }
        for id in ids.iter().take(MAX_TERMINAL_RESTARTED_IDS) {
            if is_safe_terminal_id(id) {
                self.attached_terminals.remove(id);
            }
        }
    }

    /// Synchronously fences all ordinary RPCs and runs bounded unwatch / clear-show / detach
    /// cleanup strictly on this workspace's original generation channel when still online.
    fn teardown(&mut self, disconnected: bool) -> Option<&'static str> {
        if self.state == WorkspaceState::Closed {
            return None;
        }
        self.state = WorkspaceState::Closing;
        let online = !disconnected && self.channel_matches_generation();
        self.allow_cleanup_rpc = online;
        self.browse.clear();

        let mut cleanup_error: Option<&'static str> = None;
        if self.allow_cleanup_rpc {
            let deadline = Instant::now() + self.cleanup_timeout;
            let watched_sessions: Vec<String> = self.watched_sessions.drain().collect();
            let watched_files: Vec<String> = self.watched_file_projects.drain().collect();
            let watched_git: Vec<String> = self.watched_git_projects.drain().collect();
            let attached_terms: Vec<String> = self.attached_terminals.keys().cloned().collect();
            let clear_show = self.shown_sessions;
            let unwatch_load = self.watching_load;

            let mut run_step = |ws: &mut Workspace, method: &str, params: Value, terminal: bool| {
                if !ws.allow_cleanup_rpc {
                    return;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    cleanup_error.get_or_insert(CLEANUP_FAILED);
                    return;
                }
                let res = if terminal {
                    ws.terminal_rpc_request(method, params, Some(remaining))
                } else {
                    ws.rpc_request(method, params, Some(remaining))
                };
                if res.is_err() && ws.allow_cleanup_rpc {
                    cleanup_error.get_or_insert(CLEANUP_FAILED);
                }
            };

            for sid in watched_sessions {
                run_step(self, "sessions.unwatch", json!({ "sessionId": sid }), false);
            }
            for path in watched_files {
                run_step(self, "files.unwatch", json!({ "projectPath": path }), false);
            }
            for path in watched_git {
                run_step(self, "git.unwatch", json!({ "projectPath": path }), false);
            }
            if clear_show {
                run_step(
                    self,
                    "sessions.show",
                    json!({ "sessionIds": [], "focused": false }),
                    false,
                );
            }
            if unwatch_load {
                run_step(self, "host.load.unwatch", Value::Null, false);
            }
            if self.terminal_allowed {
                for tid in attached_terms {
                    // Only detach on teardown; never kill live remote terminal processes.
                    run_step(self, "terminals.detach", json!({ "id": tid }), true);
                }
            }
        } else {
            self.watched_sessions.clear();
            self.watched_file_projects.clear();
            self.watched_git_projects.clear();
        }

        self.attached_terminals.clear();
        self.drafts.clear();
        self.rows.clear();
        self.shown_sessions = false;
        self.watching_load = false;
        self.allow_cleanup_rpc = false;
        self.state = WorkspaceState::Closed;
        cleanup_error
    }
}

// ---------------------------------------------------------------------------
// Multi-host Workspaces registry
// ---------------------------------------------------------------------------

/// Multi-host client remote workspace coordinator matching `RemoteWorkspaceService`.
///
/// Main/broker owns `SshHostHub` connections and passes generation-pinned [`HubRequestChannel`]
/// handles into [`Workspaces::open`]. Each host has at most one active workspace slot at a time,
/// fenced by a strictly monotonic generation per `host_id`.
pub struct Workspaces {
    workspaces: HashMap<String, Workspace>,
    by_host: HashMap<String, String>,
    last_generation_by_host: HashMap<String, u64>,
    cleanup_timeout: Duration,
    closed: bool,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Workspaces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Workspaces")
            .field("open_count", &self.workspaces.len())
            .field("closed", &self.closed)
            .finish()
    }
}

impl Workspaces {
    pub fn new() -> Self {
        Self::with_cleanup_timeout(DEFAULT_CLEANUP_TIMEOUT)
    }

    pub fn with_cleanup_timeout(cleanup_timeout: Duration) -> Self {
        let bounded = if cleanup_timeout.is_zero() {
            DEFAULT_CLEANUP_TIMEOUT
        } else {
            cleanup_timeout
        };
        Self {
            workspaces: HashMap::new(),
            by_host: HashMap::new(),
            last_generation_by_host: HashMap::new(),
            cleanup_timeout: bounded,
            closed: false,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn workspace_count(&self) -> usize {
        self.workspaces.len()
    }

    pub fn workspace(&self, workspace_id: &str) -> Option<&Workspace> {
        self.workspaces.get(workspace_id)
    }

    pub fn workspace_by_host(&self, host_id: &str) -> Option<&Workspace> {
        let ws_id = self.by_host.get(host_id)?;
        self.workspaces.get(ws_id)
    }

    /// Validates an `action: "open"` envelope (`hostId`, `generation`, and allowed keys) without
    /// mutating workspace state.
    pub fn validate_open_request(&self, data: &Value) -> Result<(String, u64), &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        if body.get("action").and_then(Value::as_str) != Some("open") {
            return Err(INVALID_REQUEST);
        }
        check_allowed_keys(body, OPEN_KEYS)?;
        let host_id = parse_workspace_identifier(body.get("hostId"))?;
        let generation = parse_generation(body.get("generation"))?;
        Ok((host_id, generation))
    }

    /// Cold-path handling for `service: "remote"` requests when no native workspace is open.
    ///
    /// Serves closed-slot `close` and `loadUnwatch` natively, rejects malformed/restricted
    /// payloads locally, and returns `not_found` for cold `open` or `session_closed` for
    /// cold workspace commands before any side effect.
    pub fn handle_cold(&self, data: &Value) -> Result<Value, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        let action = body
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        match action {
            "open" => {
                let _ = self.validate_open_request(data)?;
                Err(NOT_FOUND)
            }
            "send" => {
                check_allowed_keys(body, SEND_KEYS)?;
                let _ = parse_workspace_identifier(body.get("workspaceId"))?;
                let _ = parse_generation(body.get("generation"))?;
                let req = body.get("request").ok_or(INVALID_REQUEST)?;
                validate_remote_command(req)?;
                Err(SESSION_CLOSED)
            }
            "close" => {
                check_allowed_keys(body, CLOSE_KEYS)?;
                let _ = parse_workspace_identifier(body.get("workspaceId"))?;
                let _ = parse_generation(body.get("generation"))?;
                Ok(json!({ "action": "close", "closed": false }))
            }
            "loadWatch" => {
                check_allowed_keys(body, LOAD_KEYS)?;
                let _ = parse_workspace_identifier(body.get("workspaceId"))?;
                let _ = parse_generation(body.get("generation"))?;
                Err(SESSION_CLOSED)
            }
            "loadUnwatch" => {
                check_allowed_keys(body, LOAD_KEYS)?;
                let _ = parse_workspace_identifier(body.get("workspaceId"))?;
                let _ = parse_generation(body.get("generation"))?;
                Ok(json!({ "action": "loadUnwatch", "ok": false }))
            }
            "tunnels" => {
                if body.contains_key("hostId") {
                    return Err(UNEXPECTED_FIELD);
                }
                let _ = parse_workspace_identifier(body.get("workspaceId"))?;
                let _ = parse_generation(body.get("generation"))?;
                Err(SESSION_CLOSED)
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }

    /// Opens a generation-pinned remote workspace over an authorized [`HubRequestChannel`].
    ///
    /// Performs strict preflight validation before mutating any state or issuing RPCs:
    /// - Rejects unexpected fields (such as UI-supplied `platform`) with `unexpected_field`.
    /// - Rejects stale/duplicate generations with `conflict`.
    /// - Rejects offline channels with `not_found` and unrecognized platforms with `host_start_failed`.
    /// - Tears down any prior workspace on the same `host_id` using its original generation channel
    ///   before starting the new generation.
    pub fn open(
        &mut self,
        channel: HubRequestChannel,
        capabilities: WorkspaceCapabilities,
        data: &Value,
    ) -> Result<OpenWorkspaceResult, &'static str> {
        self.open_with_channel(Arc::new(channel), capabilities, data)
    }

    /// Variant of [`Self::open`] accepting any [`WorkspaceRpcChannel`] implementation.
    pub fn open_with_channel(
        &mut self,
        channel: Arc<dyn WorkspaceRpcChannel>,
        capabilities: WorkspaceCapabilities,
        data: &Value,
    ) -> Result<OpenWorkspaceResult, &'static str> {
        let (host_id, generation) = self.validate_open_request(data)?;

        if channel.host_id() != host_id || capabilities.host_id != host_id {
            return Err(INVALID_REQUEST);
        }
        let prev_gen = self
            .last_generation_by_host
            .get(&host_id)
            .copied()
            .unwrap_or(0);
        if generation <= prev_gen {
            return Err(CONFLICT);
        }
        if !channel.is_active() {
            return Err(NOT_FOUND);
        }
        let host_platform = resolve_trusted_host_platform(&capabilities.raw_platform)?;

        self.last_generation_by_host
            .insert(host_id.clone(), generation);

        let prior_cleanup_error = if let Some(prev_ws_id) = self.by_host.remove(&host_id)
            && let Some(mut prev_ws) = self.workspaces.remove(&prev_ws_id)
        {
            prev_ws.teardown(false)
        } else {
            None
        };

        if !channel.is_active() {
            return Err(NOT_FOUND);
        }

        let workspace_id = generate_uuid_v4()?;
        let host_meta = SafeRemoteHostMeta::sanitized(
            &host_id,
            &capabilities.host_name,
            &capabilities.raw_platform,
            &capabilities.host_version,
            capabilities.via.as_deref(),
        );
        let hub_generation = channel.generation();

        let mut ws = Workspace {
            workspace_id: workspace_id.clone(),
            host_id: host_id.clone(),
            workspace_generation: generation,
            hub_generation,
            host_platform,
            host_meta: host_meta.clone(),
            channel,
            state: WorkspaceState::Open,
            allow_cleanup_rpc: false,
            terminal_allowed: capabilities.terminal_allowed,
            supports_load: capabilities.supports_load,
            supports_host_fs: capabilities.supports_host_fs,
            visible: true,
            shown_sessions: false,
            watching_load: false,
            projects: ProjectDirectory::default(),
            browse: BrowseDirectory::default(),
            sessions: SessionDirectory::default(),
            agents: AgentCatalog::default(),
            drafts: HashMap::new(),
            rows: HashMap::new(),
            watched_sessions: HashSet::new(),
            watched_file_projects: HashSet::new(),
            watched_git_projects: HashSet::new(),
            attached_terminals: HashMap::new(),
            cleanup_timeout: self.cleanup_timeout,
        };

        let notifications = match ws.bootstrap() {
            Ok(frames) => frames,
            Err(code) => {
                let _ = ws.teardown(false);
                return Err(code);
            }
        };

        self.workspaces.insert(workspace_id.clone(), ws);
        self.by_host.insert(host_id, workspace_id.clone());

        let reply = json!({
            "action": "open",
            "workspaceId": workspace_id,
            "generation": generation,
            "host": host_meta,
        });
        Ok(OpenWorkspaceResult {
            workspace_id,
            generation,
            host: host_meta,
            reply,
            notifications,
            prior_cleanup_error,
        })
    }

    /// Dispatches a generation-fenced `action: "send"` command to an open remote workspace.
    pub fn send(&mut self, data: &Value) -> Result<SendWorkspaceResult, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        if body.get("action").and_then(Value::as_str) != Some("send") {
            return Err(INVALID_REQUEST);
        }
        check_allowed_keys(body, SEND_KEYS)?;
        let workspace_id = parse_workspace_identifier(body.get("workspaceId"))?;
        let generation = parse_generation(body.get("generation"))?;
        let request = body.get("request").ok_or(INVALID_REQUEST)?;

        let Some(ws) = self.workspaces.get_mut(&workspace_id) else {
            return Err(SESSION_CLOSED);
        };
        if !ws.is_open() || ws.workspace_generation != generation {
            return Err(SESSION_CLOSED);
        }
        ws.send_request(request)
    }

    /// Closes an open remote workspace if both `workspaceId` and `generation` match.
    pub fn close(&mut self, data: &Value) -> Result<CloseWorkspaceResult, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        if body.get("action").and_then(Value::as_str) != Some("close") {
            return Err(INVALID_REQUEST);
        }
        check_allowed_keys(body, CLOSE_KEYS)?;
        let workspace_id = parse_workspace_identifier(body.get("workspaceId"))?;
        let generation = parse_generation(body.get("generation"))?;

        let matches = self
            .workspaces
            .get(&workspace_id)
            .is_some_and(|ws| ws.workspace_generation == generation);
        if !matches {
            return Ok(CloseWorkspaceResult {
                closed: false,
                reply: json!({ "action": "close", "closed": false }),
            });
        }

        let mut ws = self
            .workspaces
            .remove(&workspace_id)
            .ok_or(SESSION_CLOSED)?;
        if self.by_host.get(&ws.host_id).map(String::as_str) == Some(workspace_id.as_str()) {
            self.by_host.remove(&ws.host_id);
        }
        if let Some(err) = ws.teardown(false) {
            return Err(err);
        }
        Ok(CloseWorkspaceResult {
            closed: true,
            reply: json!({ "action": "close", "closed": true }),
        })
    }

    /// Handles `action: "loadWatch"` on a generation-fenced open workspace.
    pub fn load_watch(&mut self, data: &Value) -> Result<LoadWatchResult, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        if body.get("action").and_then(Value::as_str) != Some("loadWatch") {
            return Err(INVALID_REQUEST);
        }
        check_allowed_keys(body, LOAD_KEYS)?;
        let workspace_id = parse_workspace_identifier(body.get("workspaceId"))?;
        let generation = parse_generation(body.get("generation"))?;

        let Some(ws) = self.workspaces.get_mut(&workspace_id) else {
            return Err(SESSION_CLOSED);
        };
        if !ws.is_open() || ws.workspace_generation != generation {
            return Err(SESSION_CLOSED);
        }
        ws.load_watch()
    }

    /// Handles `action: "loadUnwatch"` on a generation-fenced open workspace.
    pub fn load_unwatch(&mut self, data: &Value) -> Result<Value, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        if body.get("action").and_then(Value::as_str) != Some("loadUnwatch") {
            return Err(INVALID_REQUEST);
        }
        check_allowed_keys(body, LOAD_KEYS)?;
        let workspace_id = parse_workspace_identifier(body.get("workspaceId"))?;
        let generation = parse_generation(body.get("generation"))?;

        let Some(ws) = self.workspaces.get_mut(&workspace_id) else {
            return Ok(json!({ "action": "loadUnwatch", "ok": false }));
        };
        if !ws.is_open() || ws.workspace_generation != generation {
            return Ok(json!({ "action": "loadUnwatch", "ok": false }));
        }
        ws.load_unwatch()
    }

    /// Validates a workspace-scoped `action: "tunnels"` envelope and resolves the owning
    /// `(host_id, hub_generation)` for Main to forward to `LiveRemoteTunnelsService`.
    pub fn validate_tunnels_target(
        &self,
        data: &Value,
    ) -> Result<WorkspaceTunnelsTarget, &'static str> {
        if self.closed {
            return Err(OPERATION_RESTRICTED);
        }
        let body = data.as_object().ok_or(INVALID_REQUEST)?;
        if body.get("action").and_then(Value::as_str) != Some("tunnels") {
            return Err(INVALID_REQUEST);
        }
        if body.contains_key("hostId") {
            return Err(UNEXPECTED_FIELD);
        }
        let workspace_id = parse_workspace_identifier(body.get("workspaceId"))?;
        let generation = parse_generation(body.get("generation"))?;

        let Some(ws) = self.workspaces.get(&workspace_id) else {
            return Err(SESSION_CLOSED);
        };
        if !ws.is_open() || ws.workspace_generation != generation {
            return Err(SESSION_CLOSED);
        }
        if !ws.channel_matches_generation() {
            return Err(AGENT_UNAVAILABLE);
        }
        Ok(WorkspaceTunnelsTarget {
            workspace_id,
            workspace_generation: ws.workspace_generation,
            host_id: ws.host_id.clone(),
            hub_generation: ws.hub_generation,
        })
    }

    /// Processes a [`HubEvent`] from Main's `SshHostHub` subscription, strictly generation-fenced.
    pub fn on_hub_event(&mut self, event: &HubEvent) -> HubEventOutcome {
        if self.closed {
            return HubEventOutcome::default();
        }
        let mut outcome = HubEventOutcome::default();
        match event {
            HubEvent::HostEvent {
                generation,
                host_id,
                event,
            } => {
                if let Some(ws) = self.open_workspace_for_hub_gen_mut(host_id, *generation) {
                    outcome.notifications.extend(ws.on_host_event(event));
                }
            }
            HubEvent::TerminalEvent {
                generation,
                host_id,
                event,
            } => {
                if let Some(ws) = self.open_workspace_for_hub_gen_mut(host_id, *generation) {
                    outcome.notifications.extend(ws.on_terminal_event(event));
                }
            }
            HubEvent::TerminalAccessChanged {
                generation,
                host_id,
                allowed,
            } => {
                if let Some(ws) = self.open_workspace_for_hub_gen_mut(host_id, *generation) {
                    ws.on_terminal_access_changed(*allowed);
                }
            }
            HubEvent::TerminalsRestarted {
                generation,
                host_id,
                ids,
            } => {
                if let Some(ws) = self.open_workspace_for_hub_gen_mut(host_id, *generation) {
                    ws.on_terminals_restarted(ids);
                }
            }
            HubEvent::HostRenamed {
                generation,
                host_id,
                name,
            } => {
                if let Some(ws) = self.open_workspace_for_hub_gen_mut(host_id, *generation) {
                    let next = SafeRemoteHostMeta::sanitized(
                        &ws.host_id,
                        name,
                        &ws.host_meta.platform,
                        &ws.host_meta.version,
                        ws.host_meta.via.as_deref(),
                    );
                    if next != ws.host_meta {
                        ws.host_meta = next.clone();
                        outcome.notifications.push(WorkspaceNotification::Host {
                            workspace_id: ws.workspace_id.clone(),
                            generation: ws.workspace_generation,
                            host: next,
                        });
                    }
                }
            }
            HubEvent::Closed {
                generation,
                host_id: Some(host_id),
            }
            | HubEvent::Disconnected {
                generation,
                host_id: Some(host_id),
                resumable: false,
                ..
            } => {
                if let Some(mut ws) = self.take_workspace_for_hub_gen(host_id, *generation) {
                    let ws_id = ws.workspace_id.clone();
                    let ws_gen = ws.workspace_generation;
                    // Disconnected teardown sends zero cleanup RPCs and emits one terminal event.
                    let _ = ws.teardown(true);
                    outcome.notifications.push(WorkspaceNotification::Closed {
                        workspace_id: ws_id,
                        generation: ws_gen,
                        reason: "host_disconnected".to_owned(),
                    });
                }
            }
            HubEvent::Resync {
                generation,
                host_id: Some(host_id),
            } => {
                if let Some(mut ws) = self.take_workspace_for_hub_gen(host_id, *generation) {
                    let ws_id = ws.workspace_id.clone();
                    let ws_gen = ws.workspace_generation;
                    if let Some(err) = ws.teardown(false) {
                        outcome.cleanup_errors.push(err);
                    }
                    outcome.notifications.push(WorkspaceNotification::Resync {
                        workspace_id: ws_id,
                        generation: ws_gen,
                        reason: "host_resync".to_owned(),
                    });
                }
            }
            _ => {}
        }
        outcome
    }

    /// Updates sanitized host metadata for an open workspace when the host list changes,
    /// returning a `Host` push notification only if the sanitized representation changed.
    pub fn on_host_meta_changed(
        &mut self,
        host_id: &str,
        name: &str,
        platform: &str,
        version: &str,
        via: Option<&str>,
    ) -> Option<WorkspaceNotification> {
        if self.closed {
            return None;
        }
        let ws_id = self.by_host.get(host_id)?.clone();
        let ws = self.workspaces.get_mut(&ws_id)?;
        if !ws.is_open() {
            return None;
        }
        let next = SafeRemoteHostMeta::sanitized(&ws.host_id, name, platform, version, via);
        if next == ws.host_meta {
            return None;
        }
        ws.host_meta = next.clone();
        Some(WorkspaceNotification::Host {
            workspace_id: ws.workspace_id.clone(),
            generation: ws.workspace_generation,
            host: next,
        })
    }

    /// Permanently closes all open workspaces without closing Main's shared hubs.
    ///
    /// Subsequent requests fail closed with `Err("operation_restricted")`.
    pub fn close_all(&mut self) -> Result<(), &'static str> {
        self.closed = true;
        self.by_host.clear();
        let drained: Vec<Workspace> = self.workspaces.drain().map(|(_, ws)| ws).collect();
        let mut first_error: Option<&'static str> = None;
        for mut ws in drained {
            if let Some(err) = ws.teardown(false) {
                first_error.get_or_insert(err);
            }
        }
        if let Some(err) = first_error {
            Err(err)
        } else {
            Ok(())
        }
    }

    fn open_workspace_for_hub_gen_mut(
        &mut self,
        host_id: &str,
        hub_generation: u64,
    ) -> Option<&mut Workspace> {
        let ws_id = self.by_host.get(host_id)?.clone();
        let ws = self.workspaces.get_mut(&ws_id)?;
        (ws.is_open() && ws.hub_generation == hub_generation).then_some(ws)
    }

    fn take_workspace_for_hub_gen(
        &mut self,
        host_id: &str,
        hub_generation: u64,
    ) -> Option<Workspace> {
        let ws_id = self.by_host.get(host_id)?.clone();
        let matches = self
            .workspaces
            .get(&ws_id)
            .is_some_and(|ws| ws.is_open() && ws.hub_generation == hub_generation);
        if !matches {
            return None;
        }
        self.by_host.remove(host_id);
        self.workspaces.remove(&ws_id)
    }
}

// ---------------------------------------------------------------------------
// Validation, mapping, and projection helpers
// ---------------------------------------------------------------------------

fn check_allowed_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn parse_workspace_identifier(value: Option<&Value>) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    parse_workspace_identifier_str(s)?;
    Ok(s.to_owned())
}

fn parse_workspace_identifier_str(s: &str) -> Result<(), &'static str> {
    if s.is_empty()
        || utf16_len(s) > MAX_ID_CHARS
        || s.trim() != s
        || s.contains('*')
        || s.chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_bidi_control(c))
    {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn parse_entry_id_str(s: &str) -> Result<(), &'static str> {
    if s.is_empty()
        || utf16_len(s) > MAX_ENTRY_ID_CHARS
        || s.trim() != s
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn require_handle(value: Option<&Value>) -> Result<&str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    parse_workspace_identifier_str(s)?;
    Ok(s)
}

fn is_safe_terminal_id(s: &str) -> bool {
    !s.is_empty()
        && utf16_len(s) <= MAX_ID_CHARS
        && !s.chars().any(char::is_control)
        && s.trim() == s
}

fn require_terminal_id(value: Option<&Value>) -> Result<&str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    if !is_safe_terminal_id(s) {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn parse_terminal_dim(value: Option<&Value>, default: u16) -> Result<u16, &'static str> {
    match value {
        None => Ok(default),
        Some(v) => {
            let n = json_i64_opt(Some(v)).ok_or(INVALID_REQUEST)?;
            if !(1..=1_000).contains(&n) {
                return Err(INVALID_REQUEST);
            }
            Ok(n as u16)
        }
    }
}

fn parse_generation(value: Option<&Value>) -> Result<u64, &'static str> {
    let n = json_u64_opt(value).ok_or(INVALID_REQUEST)?;
    if n < 1 || n > MAX_SAFE_GENERATION {
        return Err(INVALID_REQUEST);
    }
    Ok(n)
}

fn json_u64_opt(value: Option<&Value>) -> Option<u64> {
    let n = json_i64_opt(value)?;
    u64::try_from(n).ok()
}

fn parse_session_index(value: Option<&Value>) -> Option<usize> {
    let n = json_i64_opt(value)?;
    if !(0..=1_000_000).contains(&n) {
        return None;
    }
    usize::try_from(n).ok()
}

fn parse_u32_opt(value: Option<&Value>) -> Option<u32> {
    let n = json_i64_opt(value)?;
    u32::try_from(n).ok()
}

fn validate_remote_command(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    if json_i64_opt(obj.get("v")) != Some(1) {
        return Err(UNSUPPORTED_VERSION);
    }
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !is_allowed_remote_op(op) {
        return Err(UNSUPPORTED_OP);
    }
    if op == "service" {
        let svc = obj
            .get("service")
            .and_then(Value::as_str)
            .ok_or(OPERATION_RESTRICTED)?;
        if !is_allowed_remote_service(svc) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    let serialized = serde_json::to_vec(raw).map_err(|_| INVALID_REQUEST)?;
    if serialized.len() > MAX_REQUEST_BYTES {
        return Err(TEXT_TOO_LONG);
    }
    Ok(())
}

fn is_safe_relative_path(rel: &str) -> bool {
    if rel.is_empty()
        || utf16_len(rel) > MAX_PATH_CHARS
        || rel.chars().any(char::is_control)
        || rel.starts_with('/')
        || rel.starts_with('\\')
    {
        return false;
    }
    let bytes = rel.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    for segment in rel.split(['/', '\\']) {
        if segment == ".." {
            return false;
        }
    }
    true
}

fn is_non_empty_show_params(params: &Value) -> bool {
    params
        .get("sessionIds")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
}

fn is_clear_show_params(params: &Value) -> bool {
    params
        .get("sessionIds")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
        && params.get("focused").and_then(Value::as_bool) == Some(false)
}

fn map_hub_error(err: &HubError, fallback: &'static str) -> &'static str {
    match err {
        HubError::StaleGeneration { .. } | HubError::Closed => SESSION_CLOSED,
        HubError::NotOnline => AGENT_UNAVAILABLE,
        HubError::OperationRestricted(_) => OPERATION_RESTRICTED,
        HubError::InvalidConfig(_) => INVALID_REQUEST,
        HubError::RequestTimeout | HubError::HandshakeTimeout | HubError::WelcomeTimeout => {
            "timeout"
        }
        HubError::Rpc(port_err) => match port_err.code {
            PortErrorCode::Forbidden
            | PortErrorCode::Restricted
            | PortErrorCode::TerminalNotAllowed => OPERATION_RESTRICTED,
            PortErrorCode::Busy => "session_busy",
            PortErrorCode::InvalidParams => INVALID_REQUEST,
            PortErrorCode::NotFound => NOT_FOUND,
            PortErrorCode::Conflict => CONFLICT,
            PortErrorCode::UnknownMethod | PortErrorCode::Unsupported => UNSUPPORTED_OP,
            PortErrorCode::Unavailable
            | PortErrorCode::AgentUnavailable
            | PortErrorCode::HostOffline
            | PortErrorCode::HostUnknown => AGENT_UNAVAILABLE,
            PortErrorCode::HostRestarted | PortErrorCode::WindowRevoked => SESSION_CLOSED,
            PortErrorCode::Timeout => "timeout",
            PortErrorCode::AuthRequired => "auth_required",
            _ => fallback,
        },
        _ => fallback,
    }
}

struct CheckedAgentOptions {
    models: Vec<Value>,
    modes: Vec<Value>,
    model: Option<String>,
    mode: Option<String>,
    model_option_id: Option<String>,
    model_choices: HashSet<String>,
    mode_option_id: Option<String>,
    mode_choices: HashSet<String>,
}

fn project_checked_agent_options(
    options_val: Option<&Value>,
    agent_id: &str,
    project_path: Option<&str>,
    platform: HostPlatform,
) -> CheckedAgentOptions {
    let empty = || CheckedAgentOptions {
        models: Vec::new(),
        modes: Vec::new(),
        model: None,
        mode: None,
        model_option_id: None,
        model_choices: HashSet::new(),
        mode_option_id: None,
        mode_choices: HashSet::new(),
    };
    let Some(entry) = options_val
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("agentId").and_then(Value::as_str) == Some(agent_id))
        })
        .and_then(Value::as_object)
    else {
        return empty();
    };

    let project_defaults = project_path.and_then(|proj| {
        let proj_key = platform.normalize_path_key(proj);
        entry
            .get("defaults")
            .and_then(Value::as_object)
            .and_then(|defs| {
                defs.iter()
                    .find(|(k, _)| platform.normalize_path_key(k) == proj_key)
                    .and_then(|(_, v)| v.as_object())
            })
    });

    let mut out = empty();

    if let Some(configs) = entry.get("config").and_then(Value::as_array) {
        for cfg in configs {
            let Some(obj) = cfg.as_object() else {
                continue;
            };
            let cat = obj.get("category").and_then(Value::as_str).unwrap_or("");
            let opt_id = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mut choice_ids = HashSet::new();
            let choices: Vec<Value> = obj
                .get("choices")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let id = c.get("value")?.as_str()?;
                    let name = c.get("name").and_then(Value::as_str).unwrap_or(id);
                    choice_ids.insert(id.to_owned());
                    Some(json!({ "id": id, "name": sanitize_host_text(name, id) }))
                })
                .collect();
            let base_val = obj.get("value").and_then(Value::as_str).map(str::to_owned);
            match cat {
                "model" => {
                    out.models = choices;
                    out.model_option_id = opt_id.or_else(|| Some("model".to_owned()));
                    out.model_choices = choice_ids;
                    out.model = project_defaults
                        .and_then(|d| d.get("model").and_then(Value::as_str).map(str::to_owned))
                        .or(base_val);
                }
                "mode" => {
                    out.modes = choices;
                    out.mode_option_id = opt_id.or_else(|| Some("mode".to_owned()));
                    out.mode_choices = choice_ids;
                    out.mode = project_defaults
                        .and_then(|d| d.get("mode").and_then(Value::as_str).map(str::to_owned))
                        .or(base_val);
                }
                _ => {}
            }
        }
    }

    out
}

fn project_git_status(status: &Value) -> Value {
    let Some(obj) = status.as_object() else {
        return json!({ "kind": "not_repo" });
    };
    if obj.get("repo").is_none_or(Value::is_null) {
        return json!({ "kind": "not_repo" });
    }
    let branch = obj
        .get("head")
        .and_then(|h| h.get("branch"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let detached = obj
        .get("head")
        .and_then(|h| h.get("detached"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let changes = obj.get("changes").cloned().unwrap_or_else(|| {
        json!({
            "staged": 0,
            "unstaged": 0,
            "untracked": 0,
            "conflicted": 0,
            "insertions": 0,
            "deletions": 0,
        })
    });
    json!({
        "kind": "repo",
        "branch": sanitize_host_text(branch, ""),
        "detached": detached,
        "changes": changes,
        "stale": obj.get("stale").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn validate_terminal_event(event: &Value) -> Option<(String, Value)> {
    let obj = event.as_object()?;
    let ev_type = obj.get("type")?.as_str()?;
    match ev_type {
        "terminal.data" => {
            let id = obj.get("id")?.as_str()?;
            let data = obj.get("data")?.as_str()?;
            if !is_safe_terminal_id(id) || utf16_len(data) > MAX_TERMINAL_DATA_CHARS {
                return None;
            }
            Some((
                id.to_owned(),
                json!({ "type": "terminal.data", "id": id, "data": data }),
            ))
        }
        "terminal.replay" => {
            let id = obj.get("id")?.as_str()?;
            let replay = obj.get("replay")?.as_str()?;
            if !is_safe_terminal_id(id) || utf16_len(replay) > MAX_TERMINAL_REPLAY_CHARS {
                return None;
            }
            Some((
                id.to_owned(),
                json!({ "type": "terminal.replay", "id": id, "replay": replay }),
            ))
        }
        "terminal.removed" => {
            let id = obj.get("id")?.as_str()?;
            if !is_safe_terminal_id(id) {
                return None;
            }
            Some((
                id.to_owned(),
                json!({ "type": "terminal.removed", "id": id }),
            ))
        }
        "terminal.info" => {
            let info = obj.get("info")?.as_object()?;
            let id = info.get("id")?.as_str()?;
            let title = info.get("title")?.as_str()?;
            let busy = info.get("busy")?.as_bool()?;
            if !is_safe_terminal_id(id) || title.contains('\0') || utf16_len(title) > 512 {
                return None;
            }
            let exit_code = match info.get("exitCode") {
                None | Some(Value::Null) => Value::Null,
                Some(v) => Value::from(json_i64_opt(Some(v))?),
            };
            Some((
                id.to_owned(),
                json!({
                    "type": "terminal.info",
                    "info": {
                        "id": id,
                        "title": title,
                        "busy": busy,
                        "exitCode": exit_code,
                    }
                }),
            ))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Focused behavioral tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};

    use crate::desktop::ssh::channel::TransportKind;
    use crate::transport::session::{PortError, WelcomeDevice, WelcomeHost};

    #[derive(Clone, Debug, PartialEq)]
    struct RecordedCall {
        generation: u64,
        terminal: bool,
        method: String,
        params: Value,
    }

    type RpcResponder =
        Arc<dyn Fn(&str, &Value, bool) -> Result<Value, HubError> + Send + Sync + 'static>;

    struct MockChannel {
        host_id: String,
        generation: u64,
        active: AtomicBool,
        calls: Mutex<Vec<RecordedCall>>,
        responder: RpcResponder,
    }

    impl MockChannel {
        fn new<F>(host_id: &str, generation: u64, responder: F) -> Arc<Self>
        where
            F: Fn(&str, &Value, bool) -> Result<Value, HubError> + Send + Sync + 'static,
        {
            Arc::new(Self {
                host_id: host_id.to_owned(),
                generation,
                active: AtomicBool::new(true),
                calls: Mutex::new(Vec::new()),
                responder: Arc::new(responder),
            })
        }

        fn set_active(&self, active: bool) {
            self.active.store(active, Ordering::Release);
        }

        fn calls(&self) -> Vec<RecordedCall> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn clear_calls(&self) {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
    }

    impl WorkspaceRpcChannel for MockChannel {
        fn host_id(&self) -> &str {
            &self.host_id
        }

        fn generation(&self) -> u64 {
            self.generation
        }

        fn is_active(&self) -> bool {
            self.active.load(Ordering::Acquire)
        }

        fn request(
            &self,
            method: &str,
            params: Value,
            _timeout: Option<Duration>,
        ) -> Result<Value, HubError> {
            if !self.is_active() {
                return Err(HubError::NotOnline);
            }
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(RecordedCall {
                    generation: self.generation,
                    terminal: false,
                    method: method.to_owned(),
                    params: params.clone(),
                });
            (self.responder)(method, &params, false)
        }

        fn upload(
            &self,
            method: &str,
            mut params: Value,
            bytes: Vec<u8>,
        ) -> Result<Value, HubError> {
            assert_eq!(params["source"], json!({}));
            params["source"]["bytes"] = json!(bytes);
            self.request(method, params, None)
        }

        fn notify(&self, _method: &str, _params: Value) -> Result<(), HubError> {
            if !self.is_active() {
                return Err(HubError::NotOnline);
            }
            Ok(())
        }

        fn terminal_request(
            &self,
            method: &str,
            params: Value,
            _timeout: Option<Duration>,
        ) -> Result<Value, HubError> {
            if !self.is_active() {
                return Err(HubError::NotOnline);
            }
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(RecordedCall {
                    generation: self.generation,
                    terminal: true,
                    method: method.to_owned(),
                    params: params.clone(),
                });
            (self.responder)(method, &params, true)
        }
    }

    fn linux_caps(host_id: &str, terminal_allowed: bool) -> WorkspaceCapabilities {
        WorkspaceCapabilities {
            host_id: host_id.to_owned(),
            host_name: "Dev Linux".to_owned(),
            raw_platform: "Ubuntu 24.04".to_owned(),
            host_version: "1.4.0".to_owned(),
            via: Some("ssh".to_owned()),
            terminal_allowed,
            supports_load: true,
            supports_host_fs: true,
            supports_data_lane: true,
            features: vec![LOAD_FEATURE.to_owned(), HOST_FS_FEATURE.to_owned()],
        }
    }

    fn win_caps(host_id: &str) -> WorkspaceCapabilities {
        WorkspaceCapabilities {
            host_id: host_id.to_owned(),
            host_name: "Win Workstation".to_owned(),
            raw_platform: "Windows 11 (26300)".to_owned(),
            host_version: "1.4.0".to_owned(),
            via: Some("direct".to_owned()),
            terminal_allowed: false,
            supports_load: true,
            supports_host_fs: true,
            supports_data_lane: true,
            features: vec![LOAD_FEATURE.to_owned(), HOST_FS_FEATURE.to_owned()],
        }
    }

    fn standard_linux_channel(generation: u64) -> Arc<MockChannel> {
        let project = "/home/alice/repo";
        MockChannel::new("host-linux", generation, move |method, params, terminal| {
            if terminal {
                return match method {
                    "terminals.list" => Ok(json!([])),
                    "terminals.create" => Ok(json!({
                        "id": format!("term-{generation}"),
                        "projectPath": params["projectPath"],
                        "shell": "bash",
                        "title": "bash",
                        "busy": false,
                    })),
                    "terminals.attach" => Ok(json!({ "replay": "welcome\r\n" })),
                    "terminals.detach" | "terminals.input" | "terminals.resize"
                    | "terminals.ack" => Ok(Value::Null),
                    "terminals.kill" => panic!("teardown must never call terminals.kill"),
                    _ => Err(HubError::Rpc(PortError {
                        code: PortErrorCode::UnknownMethod,
                        message: "unknown".to_owned(),
                        log: None,
                        data: None,
                    })),
                };
            }
            match method {
                "projects.list" => Ok(json!([{
                    "name": "repo",
                    "path": project,
                    "missing": false,
                    "pinnedAt": null,
                    "archivedAt": null,
                    "repositories": [{ "git": true }]
                }])),
                "sessions.list" => Ok(json!([{
                    "id": "sess-linux-1",
                    "agentId": "codex",
                    "projectPath": project,
                    "title": "Existing remote chat",
                    "createdAt": 1000,
                    "updatedAt": 2000,
                    "permissionCount": 0,
                    "status": "ready",
                    "origin": "user",
                    "pinnedAt": null,
                    "archivedAt": null
                }])),
                "agents.list" | "agents.check" => Ok(json!([
                    { "id": "codex", "name": "Codex", "state": "ready", "registered": true },
                    { "id": "fake-agent", "name": "Fake", "state": "ready", "registered": true }
                ])),
                "agents.options" => Ok(json!([{
                    "agentId": "codex",
                    "defaults": {
                        "/home/alice/repo": { "model": "gpt-5" }
                    },
                    "config": [{
                        "id": "model",
                        "category": "model",
                        "value": "gpt-4",
                        "choices": [
                            { "value": "gpt-4", "name": "GPT-4" },
                            { "value": "gpt-5", "name": "GPT-5" }
                        ]
                    }]
                }])),
                "sessions.open" => Ok(json!({
                    "session": {
                        "id": "sess-linux-1",
                        "title": "Existing remote chat",
                        "status": "ready"
                    },
                    "entries": [
                        { "kind": "user", "id": "u1", "content": [{ "type": "text", "text": "hi remote" }] },
                        {
                            "kind": "tool",
                            "id": "perm-1",
                            "title": "Run shell",
                            "status": "pending",
                            "permission": {
                                "requestId": "req-1",
                                "options": [{ "id": "allow", "name": "Allow", "kind": "allow_once" }]
                            }
                        }
                    ],
                    "older": 2
                })),
                "sessions.page" => Ok(json!({
                    "entries": [
                        { "kind": "user", "id": "u0", "content": [{ "type": "text", "text": "earlier" }] }
                    ],
                    "older": null
                })),
                "sessions.watch"
                | "sessions.unwatch"
                | "sessions.show"
                | "sessions.prompt"
                | "sessions.cancel"
                | "sessions.rename"
                | "sessions.pin"
                | "sessions.sideAsk"
                | "sessions.sideStop"
                | "permissions.respond"
                | "files.watch"
                | "files.unwatch"
                | "git.unwatch"
                | "projects.pin"
                | "host.load.unwatch" => Ok(Value::Null),
                "media.read" => Ok(json!({ "kind": "forbidden" })),
                "files.list" => Ok(json!({
                    "paths": ["README.md", "logo.png"],
                    "folders": ["src"],
                    "truncated": false
                })),
                "files.upload" | "files.delete" => Ok(Value::Null),
                "files.write" => Ok(
                    json!({"size":2,"version":crate::desktop::account::store::sha256_hex(b"hi")}),
                ),
                "files.read" => {
                    if params["path"] == "logo.png" {
                        Ok(json!({ "kind": "media", "path": "logo.png" }))
                    } else {
                        Ok(
                            json!({ "kind": "text", "path": params["path"], "text": "# Remote\n","size":9,"editable":true,"version":"a".repeat(64) }),
                        )
                    }
                }
                "git.status" => Ok(json!({
                    "repo": { "root": project },
                    "head": { "branch": "main", "detached": false },
                    "changes": { "staged": 1, "unstaged": 0, "untracked": 0, "conflicted": 0, "insertions": 2, "deletions": 0 },
                    "stale": false
                })),
                "sessions.search" => Ok(json!({
                    "hits": [{ "sessionId": "sess-linux-1", "entryId": "u1", "role": "user", "snippet": "hi remote", "archived": false }],
                    "indexing": null
                })),
                "host.load.watch" => Ok(json!({
                    "load": {
                        "at": 4200,
                        "cpu": { "percent": 24.5, "cores": 8 },
                        "memory": { "used": 4_000_000_000u64, "total": 16_000_000_000u64, "state": "normal" }
                    }
                })),
                "fs.roots" => Ok(json!({
                    "home": "/home/alice",
                    "sep": "/",
                    "roots": [
                        { "label": "Home", "path": "/home/alice", "kind": "home" },
                        { "label": "Bad Win", "path": "C:\\Windows", "kind": "drive" }
                    ]
                })),
                "fs.listDir" => Ok(json!({
                    "path": params["path"],
                    "parent": "/home",
                    "entries": [
                        { "name": "new-app", "path": "/home/alice/new-app", "kind": "dir", "readable": true },
                        { "name": "secret.txt", "path": "/home/alice/secret.txt", "kind": "file", "readable": true },
                        { "name": "link-dir", "path": "/home/alice/link-dir", "kind": "symlink", "readable": true }
                    ],
                    "truncated": false
                })),
                "projects.add" => Ok(json!({
                    "name": "new-app",
                    "path": params["path"],
                    "missing": false,
                    "pinnedAt": null,
                    "archivedAt": null
                })),
                _ => Err(HubError::Rpc(PortError {
                    code: PortErrorCode::UnknownMethod,
                    message: "unknown".to_owned(),
                    log: None,
                    data: None,
                })),
            }
        })
    }

    #[test]
    fn hub_request_channel_implements_workspace_rpc_channel() {
        // Compile-time check that Workspaces::open directly accepts HubRequestChannel.
        fn _check(ws: &mut Workspaces, ch: HubRequestChannel, caps: WorkspaceCapabilities) {
            let _ = ws.open(
                ch,
                caps,
                &json!({ "action": "open", "hostId": "h", "generation": 1 }),
            );
        }
        let snap = HubSnapshot {
            state: HubState::Online,
            generation: 3,
            host_id: Some("host-snap".to_owned()),
            device_id: "dev-1".to_owned(),
            transport: TransportKind::Ssh,
            loopback: None,
            welcome: Some(Welcome {
                protocol: 4,
                host: WelcomeHost {
                    name: "Prod\u{202E}Box".to_owned(),
                    platform: "Ubuntu 24.04".to_owned(),
                    version: "2.0.0".to_owned(),
                    system_name: None,
                    device_id: None,
                },
                features: vec![LOAD_FEATURE.to_owned(), HOST_FS_FEATURE.to_owned()],
                role: "control".to_owned(),
                device: WelcomeDevice {
                    id: "dev-1".to_owned(),
                    name: "Desktop".to_owned(),
                },
                terminal: true,
                addresses: Vec::new(),
                relay: None,
                resume: None,
                resumed: None,
                account: None,
                client_id: None,
                daemon: None,
            }),
            bootstrap: None,
            terminal_allowed: true,
            supports_data_lane: true,
            last_error: None,
        };
        let caps = WorkspaceCapabilities::from_hub_snapshot(&snap, Some("ssh")).unwrap();
        assert_eq!(caps.host_id, "host-snap");
        assert!(caps.terminal_allowed);
        assert!(caps.supports_load);
        assert!(caps.supports_host_fs);
    }

    #[test]
    fn remote_permission_guards_match_server_and_client_contracts() {
        for (method, params) in [
            ("projects.list", Value::Null),
            ("host.load.watch", Value::Null),
            ("host.load.unwatch", Value::Null),
            ("sessions.search", json!({ "query": "test" })),
            (
                "attachments.add",
                json!({ "source": { "name": "note.txt", "mimeType": "text/plain" } }),
            ),
            (
                "files.upload",
                json!({ "source": { "name": "note.txt", "mimeType": "text/plain" } }),
            ),
        ] {
            assert!(
                is_remote_host_method_allowed(method, &params),
                "expected {method} allowed"
            );
        }

        for (method, params) in [
            ("media.open", json!({ "path": "/tmp/a.png" })),
            ("media.authorize", json!({ "path": "/tmp/a.png" })),
            ("artifacts.content", json!({ "id": "a1" })),
            ("artifacts.runtime", json!({ "id": "a1" })),
            ("attachments.add", json!({ "source": { "grantId": "g-1" } })),
            ("files.upload", json!({ "source": { "grantId": "g-1" } })),
            ("terminals.list", json!({})),
            ("", Value::Null),
        ] {
            assert!(
                !is_remote_host_method_allowed(method, &params),
                "expected {method} forbidden"
            );
        }

        for local in DESKTOP_LOCAL_SERVICES {
            assert!(!is_allowed_remote_service(local));
            assert!(is_desktop_local_service(local));
        }
        for remote in [
            "projects", "sessions", "files", "git", "search", "terminal", "market",
        ] {
            assert!(is_allowed_remote_service(remote));
            assert!(!is_desktop_local_service(remote));
        }
    }

    #[test]
    fn preflight_and_cold_validation_occur_before_side_effects() {
        let mut ws = Workspaces::new();

        // Cold close and loadUnwatch succeed cleanly when no workspace is open.
        assert_eq!(
            ws.handle_cold(&json!({ "action": "close", "workspaceId": "ws-1", "generation": 1 })),
            Ok(json!({ "action": "close", "closed": false }))
        );
        assert_eq!(
            ws.handle_cold(
                &json!({ "action": "loadUnwatch", "workspaceId": "ws-1", "generation": 1 })
            ),
            Ok(json!({ "action": "loadUnwatch", "ok": false }))
        );
        assert_eq!(
            ws.handle_cold(&json!({ "action": "open", "hostId": "host-linux", "generation": 1, "platform": "linux" })),
            Err(UNEXPECTED_FIELD)
        );
        assert_eq!(
            ws.handle_cold(&json!({ "action": "open", "hostId": "host-linux", "generation": 1 })),
            Err(NOT_FOUND)
        );
        assert_eq!(
            ws.handle_cold(&json!({
                "action": "send",
                "workspaceId": "ws-1",
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "settings", "token": 1, "data": {} }
            })),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            ws.handle_cold(&json!({
                "action": "send",
                "workspaceId": "ws-1",
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "files", "token": 1, "data": {} }
            })),
            Err(SESSION_CLOSED)
        );
        assert_eq!(
            ws.handle_cold(
                &json!({ "action": "loadWatch", "workspaceId": "ws-1", "generation": 1 })
            ),
            Err(SESSION_CLOSED)
        );
        assert_eq!(
            ws.handle_cold(&json!({ "action": "tunnels", "workspaceId": "ws-1", "generation": 1 })),
            Err(SESSION_CLOSED)
        );

        // Preflight rejects an unrecognized platform BEFORE mutating generation or issuing RPCs.
        let ch = standard_linux_channel(1);
        let mut bad_caps = linux_caps("host-linux", false);
        bad_caps.raw_platform = "unknown-os".to_owned();
        assert_eq!(
            ws.open_with_channel(
                Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
                bad_caps,
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 })
            ),
            Err(HOST_START_FAILED)
        );
        assert_eq!(ch.calls().len(), 0);
        assert_eq!(ws.workspace_count(), 0);

        // Because generation 1 was not committed, opening generation 1 natively now succeeds.
        let opened = ws
            .open_with_channel(
                Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 }),
            )
            .unwrap();
        assert_eq!(opened.generation, 1);

        // Once committed, unsupported service emits an error frame on the workspace stream.
        let res = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": {
                    "v": 1,
                    "id": 0,
                    "op": "service",
                    "service": "market",
                    "token": 55,
                    "data": { "action": "list" }
                }
            }))
            .unwrap();
        assert_eq!(res.reply, json!({ "action": "send", "ok": true }));
        assert_eq!(
            res.notifications[0].to_wire_value()["frame"]["error"],
            UNSUPPORTED_OP
        );
    }

    #[test]
    fn open_bootstrap_cross_os_paths_and_mapped_commands_work_end_to_end() {
        let mut ws = Workspaces::new();
        let linux_ch = standard_linux_channel(1);

        // UI cannot supply platform on open.
        assert_eq!(
            ws.open_with_channel(
                Arc::clone(&linux_ch) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1, "platform": "linux" })
            ),
            Err(UNEXPECTED_FIELD)
        );

        let opened = ws
            .open_with_channel(
                Arc::clone(&linux_ch) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 }),
            )
            .unwrap();
        assert_eq!(opened.host.name, "Dev Linux");
        assert_eq!(opened.host.via.as_deref(), Some("ssh"));
        assert_eq!(opened.notifications.len(), 2);

        let catalog = opened.notifications[0].to_wire_value();
        assert_eq!(catalog["event"], "frame");
        assert_eq!(catalog["frame"]["op"], "catalog");
        assert_eq!(catalog["frame"]["projects"][0]["path"], "/home/alice/repo");
        assert_eq!(catalog["frame"]["projects"][0]["git"], true);
        let project_handle = catalog["frame"]["projects"][0]["handle"]
            .as_str()
            .unwrap()
            .to_owned();
        let session_handle = catalog["frame"]["sessions"][0]["handle"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(!project_handle.is_empty());
        assert!(!session_handle.is_empty());

        let agents = opened.notifications[1].to_wire_value();
        assert_eq!(agents["frame"]["op"], "agents");
        assert_eq!(agents["frame"]["agents"].as_array().unwrap().len(), 1);
        assert_eq!(agents["frame"]["agents"][0]["id"], "codex");

        // Cross-OS Windows path rejected on Linux workspace.
        let bad_path = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": {
                    "v": 1, "id": 1, "op": "checkagent", "token": 10,
                    "project": "C:\\Windows\\System32", "agent": "codex"
                }
            }))
            .unwrap();
        assert_eq!(
            bad_path.notifications[0].to_wire_value()["frame"]["error"],
            INVALID_PATH
        );

        // Valid Linux path honors remote project defaults in checkagent.
        let ok_agent = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": {
                    "v": 1, "id": 1, "op": "checkagent", "token": 11,
                    "project": "/home/alice/repo", "agent": "codex"
                }
            }))
            .unwrap();
        assert_eq!(
            ok_agent.notifications[0].to_wire_value()["frame"]["agent"]["model"],
            "gpt-5"
        );

        // Open session -> thread snapshot with permission row -> choose + prompt + threadmedia + cancel + page.
        let open_sess = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "open", "epoch": 1, "session": "sess-linux-1" }
            }))
            .unwrap();
        assert_eq!(
            open_sess.notifications[0].to_wire_value()["frame"]["op"],
            "thread"
        );
        assert_eq!(
            ws.workspace(&opened.workspace_id).unwrap().bound_session(1),
            Some("sess-linux-1")
        );

        let binding = open_sess.notifications[0].to_wire_value()["frame"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["entry"] == "perm-1")
            .unwrap()["binding"]
            .clone();
        let unsigned = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "choose", "entry": "perm-1", "request": "req-1", "option": "allow" }
            }))
            .unwrap();
        assert_eq!(
            unsigned.notifications[0].to_wire_value()["frame"]["error"],
            "permission_request_mismatch"
        );
        let choose = ws.send(&json!({
            "action":"send","workspaceId":opened.workspace_id,"generation":1,
            "request":{"v":1,"id":1,"op":"choose","entry":"perm-1","request":"req-1","option":"allow","binding":binding}
        })).unwrap();
        assert!(choose.notifications.is_empty());

        let prompt = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "prompt", "text": "hello remote" }
            }))
            .unwrap();
        assert_eq!(
            prompt.notifications[0].to_wire_value()["frame"]["op"],
            "accepted"
        );

        let media = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": {
                    "v": 1, "id": 1, "op": "threadmedia", "token": 605,
                    "source": { "kind": "file", "path": "sample.png" }
                }
            }))
            .unwrap();
        assert_eq!(
            media.notifications[0].to_wire_value()["frame"]["result"]["status"],
            "forbidden"
        );

        // Session handle respected: forged handle rejected, issued handle succeeds.
        let forged_sess = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": {
                    "v": 1, "id": 1, "op": "service", "service": "sessions", "token": 30,
                    "data": { "action": "rename", "handle": "forged-handle", "title": "Oops" }
                }
            }))
            .unwrap();
        assert_eq!(
            forged_sess.notifications[0].to_wire_value()["frame"]["error"],
            SESSION_CLOSED
        );

        let valid_sess = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": {
                    "v": 1, "id": 1, "op": "service", "service": "sessions", "token": 31,
                    "data": { "action": "rename", "handle": session_handle, "title": "Renamed" }
                }
            }))
            .unwrap();
        assert_eq!(
            valid_sess.notifications[0].to_wire_value()["frame"]["data"]["ok"],
            true
        );

        // Windows workspace rejects POSIX paths.
        let win_ch = MockChannel::new("host-win", 1, |method, _, _| match method {
            "projects.list" => Ok(
                json!([{ "name": "repo", "path": "C:\\Users\\bob\\repo", "missing": false, "pinnedAt": null, "archivedAt": null }]),
            ),
            "sessions.list" | "agents.list" => Ok(json!([])),
            _ => Ok(Value::Null),
        });
        let win_ws = ws
            .open_with_channel(
                win_ch,
                win_caps("host-win"),
                &json!({ "action": "open", "hostId": "host-win", "generation": 1 }),
            )
            .unwrap();
        let posix_on_win = ws
            .send(&json!({
                "action": "send",
                "workspaceId": win_ws.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "addproject", "path": "/etc/passwd" }
            }))
            .unwrap();
        assert_eq!(
            posix_on_win.notifications[0].to_wire_value()["frame"]["error"],
            INVALID_PATH
        );
    }

    #[test]
    fn remote_files_use_bound_rows_editor_contract_and_binary_uploads() {
        let mut ws = Workspaces::new();
        let ch = standard_linux_channel(1);
        let opened = ws
            .open_with_channel(
                ch.clone(),
                linux_caps("host-linux", false),
                &json!({"action":"open","hostId":"host-linux","generation":1}),
            )
            .unwrap();
        ws.send(
            &json!({"action":"send","workspaceId":opened.workspace_id,"generation":1,
            "request":{"v":1,"id":1,"op":"open","epoch":1,"session":"sess-linux-1"}}),
        )
        .unwrap();
        let mut files = |id: usize, mut data: Value| {
            data["project"] = json!("/home/alice/repo");
            let response = ws
                .send(
                    &json!({"action":"send","workspaceId":opened.workspace_id,"generation":1,
                "request":{"v":1,"id":id,"op":"service","service":"files","token":1,"data":data}}),
                )
                .unwrap();
            response.notifications[0].to_wire_value()["frame"].clone()
        };
        ch.clear_calls();
        let upload = json!({"action":"upload","folder":"src","name":"\u{4f60}\u{597d}.txt","dataBase64":"aGk="});
        assert_eq!(files(2, upload.clone())["error"], OPERATION_RESTRICTED);
        assert_eq!(
            files(
                1,
                json!({"action":"upload","folder":"","name":"a","localPath":"C:\\a"})
            )["error"],
            OPERATION_RESTRICTED
        );
        assert_eq!(
            files(
                1,
                json!({"action":"upload","folder":".git","name":"a","dataBase64":"aGk="})
            )["error"],
            INVALID_PATH
        );
        assert!(ch.calls().is_empty());
        assert_eq!(
            files(1, upload)["data"],
            json!({"path":"src/\u{4f60}\u{597d}.txt","size":2})
        );
        assert_eq!(
            ch.calls()[0].params,
            json!({"projectPath":"/home/alice/repo","path":"src/\u{4f60}\u{597d}.txt","replace":false,"source":{"bytes":[104,105]}})
        );
        let mut delete = json!({"action":"delete","paths":["sub/path","sub"],"permanently":false,"confirmed":false});
        assert_eq!(files(1, delete.clone())["error"], OPERATION_RESTRICTED);
        delete["confirmed"] = json!(true);
        assert_eq!(files(2, delete.clone())["error"], OPERATION_RESTRICTED);
        assert_eq!(
            files(1, delete.clone())["data"],
            json!({"status":"done","paths":["sub"]})
        );
        assert_eq!(
            ch.calls().last().unwrap().params,
            json!({"projectPath":"/home/alice/repo","paths":["sub"],"permanently":false})
        );
        delete["paths"] = json!(["sub", "../file"]);
        assert_eq!(files(1, delete)["error"], INVALID_PATH);
        assert_eq!(
            ch.calls()
                .iter()
                .filter(|call| call.method == "files.delete")
                .count(),
            1
        );
        let editor = json!({"action":"preview","editor":true,"path":"README.md"});
        assert_eq!(files(1, editor)["data"]["text"], "# Remote\n");
        let probe = files(
            1,
            json!({"action":"probe","path":"README.md","editor":true}),
        );
        assert!(probe["data"].get("text").is_none());
        let mut write = json!({"action":"write","path":"README.md","version":"b".repeat(64),"editor":true,"text":"hi"});
        assert_eq!(files(1, write.clone())["error"], CONFLICT);
        assert!(!ch.calls().iter().any(|call| call.method == "files.write"));
        write["version"] = probe["data"]["version"].clone();
        assert_eq!(files(1, write)["data"]["size"], 2);
        assert_eq!(
            files(
                1,
                json!({"action":"saveCopy","path":"src/demo.txt","editor":true,"text":"hi"})
            )["data"]["path"],
            "src/demo copy.txt"
        );
        let _ = files(1, json!({"action":"list"}));
        let mut changes = |generation, project: &str| {
            ws.on_hub_event(&HubEvent::HostEvent {
                generation,
                host_id: "host-linux".to_owned(),
                event: json!({"type":"files.changed","projectPath":project}),
            })
            .notifications
        };
        assert!(changes(1, "/not/watched").is_empty());
        assert!(changes(2, "/home/alice/repo").is_empty());
        let events = changes(1, "/home/alice/repo");
        assert_eq!(events.len(), 1);
        let message = events[0].to_wire_value();
        assert_eq!(message["frame"]["id"], 1);
        assert_eq!(
            message["frame"]["data"],
            json!({"event":"changed","project":"/home/alice/repo"})
        );
    }

    #[test]
    fn remote_browse_files_git_and_search_enforce_handles_and_project_scope() {
        let mut ws = Workspaces::new();
        let ch = standard_linux_channel(1);
        let opened = ws
            .open_with_channel(
                Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 }),
            )
            .unwrap();

        // browseRoots filters out cross-OS Windows roots.
        let roots = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "projects", "token": 1, "data": { "action": "browseRoots" } }
            }))
            .unwrap();
        let roots_data = &roots.notifications[0].to_wire_value()["frame"]["data"];
        assert_eq!(roots_data["roots"].as_array().unwrap().len(), 1);
        assert_eq!(roots_data["roots"][0]["path"], "/home/alice");
        let home_handle = roots_data["homeHandle"].as_str().unwrap().to_owned();

        // browseDir returns ONLY readable directories (excludes files and symlinks).
        let dir = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "projects", "token": 2, "data": { "action": "browseDir", "handle": home_handle } }
            }))
            .unwrap();
        let entries = dir.notifications[0].to_wire_value()["frame"]["data"]["entries"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "new-app");
        let new_app_handle = entries[0]["handle"].as_str().unwrap().to_owned();

        // Forged handle rejected on chooseFolder; issued handle succeeds.
        let forged = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "projects", "token": 3, "data": { "action": "chooseFolder", "handle": "forged-handle" } }
            }))
            .unwrap();
        assert_eq!(
            forged.notifications[0].to_wire_value()["frame"]["error"],
            PROJECT_UNAVAILABLE
        );

        let chosen = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "projects", "token": 4, "data": { "action": "chooseFolder", "handle": new_app_handle } }
            }))
            .unwrap();
        assert_eq!(
            chosen.notifications[0].to_wire_value()["frame"]["data"]["project"]["path"],
            "/home/alice/new-app"
        );

        // browsePath rejects relative path.
        let rel_browse = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "projects", "token": 5, "data": { "action": "browsePath", "path": "relative/dir" } }
            }))
            .unwrap();
        assert_eq!(
            rel_browse.notifications[0].to_wire_value()["frame"]["error"],
            INVALID_REQUEST
        );

        // Files preview returns unsupported for media without local disk access; traversal rejected.
        let preview = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "service", "service": "files", "token": 6, "data": { "action": "preview", "project": "/home/alice/repo", "path": "logo.png" } }
            }))
            .unwrap();
        assert_eq!(
            preview.notifications[0].to_wire_value()["frame"]["data"]["reason"],
            "unsupported"
        );

        let traversal = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "service", "service": "files", "token": 7, "data": { "action": "read", "project": "/home/alice/repo", "path": "../secret" } }
            }))
            .unwrap();
        assert_eq!(
            traversal.notifications[0].to_wire_value()["frame"]["error"],
            INVALID_PATH
        );

        // Git rejects unauthorized project path.
        let unauth_git = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "service", "service": "git", "token": 8, "data": { "action": "status", "project": "/etc/shadow" } }
            }))
            .unwrap();
        assert_eq!(
            unauth_git.notifications[0].to_wire_value()["frame"]["error"],
            PROJECT_UNAVAILABLE
        );

        let ok_git = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "service", "service": "git", "token": 9, "data": { "action": "status", "project": "/home/alice/repo" } }
            }))
            .unwrap();
        assert_eq!(
            ok_git.notifications[0].to_wire_value()["frame"]["data"]["branch"],
            "main"
        );
    }

    #[test]
    fn load_watch_unwatch_and_validated_hub_events_respect_generation_fencing() {
        let mut ws = Workspaces::new();
        let ch = standard_linux_channel(7);
        let opened = ws
            .open_with_channel(
                Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 }),
            )
            .unwrap();

        let watched = ws
            .load_watch(&json!({
                "action": "loadWatch",
                "workspaceId": opened.workspace_id,
                "generation": 1
            }))
            .unwrap();
        assert_eq!(watched.load.cpu.cores, 8);
        assert!(ws.workspace(&opened.workspace_id).unwrap().watching_load());

        // Matching hub generation forwards validated host.load.
        let ev = ws.on_hub_event(&HubEvent::HostEvent {
            generation: 7,
            host_id: "host-linux".to_owned(),
            event: json!({
                "type": "host.load",
                "load": {
                    "at": 6200,
                    "cpu": { "percent": 31.0, "cores": 8 },
                    "memory": { "used": 4_100_000_000u64, "total": 16_000_000_000u64, "state": "plenty" }
                }
            }),
        });
        assert_eq!(ev.notifications.len(), 1);
        assert_eq!(ev.notifications[0].to_wire_value()["event"], "hostLoad");

        // Stale hub generation and malformed/forbidden events are dropped silently.
        let stale = ws.on_hub_event(&HubEvent::HostEvent {
            generation: 6,
            host_id: "host-linux".to_owned(),
            event: json!({
                "type": "host.load",
                "load": {
                    "at": 6300,
                    "cpu": { "percent": 10.0, "cores": 8 },
                    "memory": { "used": 1, "total": 2, "state": "plenty" }
                }
            }),
        });
        assert!(stale.notifications.is_empty());

        let bad_load = ws.on_hub_event(&HubEvent::HostEvent {
            generation: 7,
            host_id: "host-linux".to_owned(),
            event: json!({
                "type": "host.load",
                "load": {
                    "at": 6400,
                    "cpu": { "percent": 999.0, "cores": 8 },
                    "memory": { "used": 1, "total": 2, "state": "plenty" }
                }
            }),
        });
        assert!(bad_load.notifications.is_empty());

        let browser_call = ws.on_hub_event(&HubEvent::HostEvent {
            generation: 7,
            host_id: "host-linux".to_owned(),
            event: json!({ "type": "browser.call", "url": "https://example.com" }),
        });
        assert!(browser_call.notifications.is_empty());

        // HostRenamed scrubs BiDi/control chars and emits host push.
        let renamed = ws.on_hub_event(&HubEvent::HostRenamed {
            generation: 7,
            host_id: "host-linux".to_owned(),
            name: "Prod\u{202E}\nBox".to_owned(),
        });
        assert_eq!(renamed.notifications.len(), 1);
        assert_eq!(
            renamed.notifications[0].to_wire_value()["host"]["name"],
            "Prod Box"
        );

        let unwatched = ws
            .load_unwatch(&json!({
                "action": "loadUnwatch",
                "workspaceId": opened.workspace_id,
                "generation": 1
            }))
            .unwrap();
        assert_eq!(unwatched, json!({ "action": "loadUnwatch", "ok": true }));
    }

    #[test]
    fn close_disconnect_resync_and_terminal_cleanup_enforce_zero_tail_frames() {
        let mut ws = Workspaces::new();
        let ch1 = standard_linux_channel(1);
        let opened1 = ws
            .open_with_channel(
                Arc::clone(&ch1) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 }),
            )
            .unwrap();

        // Terminal denied with zero RPCs when terminal_allowed is false.
        ch1.clear_calls();
        let denied = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened1.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "terminal", "token": 10, "data": { "action": "list", "project": "/home/alice/repo" } }
            }))
            .unwrap();
        assert_eq!(
            denied.notifications[0].to_wire_value()["frame"]["error"],
            OPERATION_RESTRICTED
        );
        assert!(ch1.calls().is_empty());

        // Grant terminal access via HubEvent; command override must fail closed with zero RPCs.
        ws.on_hub_event(&HubEvent::TerminalAccessChanged {
            generation: 1,
            host_id: "host-linux".to_owned(),
            allowed: true,
        });
        let forbidden_cmd = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened1.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "terminal", "token": 109, "data": { "action": "create", "project": "/home/alice/repo", "command": "/bin/sh" } }
            }))
            .unwrap();
        assert_eq!(
            forbidden_cmd.notifications[0].to_wire_value()["frame"]["error"],
            OPERATION_RESTRICTED
        );
        assert!(ch1.calls().is_empty());

        let created_term = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened1.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 0, "op": "service", "service": "terminal", "token": 11, "data": { "action": "create", "project": "/home/alice/repo", "cols": 80, "rows": 24 } }
            }))
            .unwrap();
        assert!(created_term.notifications[0].to_wire_value()["frame"]["error"].is_null());
        assert!(
            ch1.calls()
                .iter()
                .any(|c| c.terminal && c.method == "terminals.create")
        );
        assert!(
            !ch1.calls()
                .iter()
                .any(|c| !c.terminal && c.method.starts_with("terminals."))
        );

        let _ = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened1.workspace_id,
                "generation": 1,
                "request": { "v": 1, "id": 1, "op": "open", "epoch": 1, "session": "sess-linux-1" }
            }))
            .unwrap();
        let _ = ws.send(&json!({
            "action": "send",
            "workspaceId": opened1.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "service", "service": "files", "token": 12, "data": { "action": "list", "project": "/home/alice/repo" } }
        })).unwrap();
        let _ = ws.send(&json!({
            "action": "send",
            "workspaceId": opened1.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "service", "service": "git", "token": 13, "data": { "action": "status", "project": "/home/alice/repo" } }
        })).unwrap();
        let _ = ws
            .load_watch(&json!({
                "action": "loadWatch",
                "workspaceId": opened1.workspace_id,
                "generation": 1
            }))
            .unwrap();

        // Active close sends bounded unwatch/clear-show/detach on generation 1 and never kills terminals.
        ch1.clear_calls();
        let closed = ws
            .close(&json!({
                "action": "close",
                "workspaceId": opened1.workspace_id,
                "generation": 1
            }))
            .unwrap();
        assert!(closed.closed);
        let calls = ch1.calls();
        assert!(
            calls
                .iter()
                .any(|c| c.generation == 1 && c.method == "sessions.unwatch")
        );
        assert!(
            calls
                .iter()
                .any(|c| c.generation == 1 && c.method == "files.unwatch")
        );
        assert!(
            calls
                .iter()
                .any(|c| c.generation == 1 && c.method == "git.unwatch")
        );
        assert!(
            calls
                .iter()
                .any(|c| c.generation == 1 && c.method == "host.load.unwatch")
        );
        assert!(calls.iter().any(|c| c.generation == 1
            && c.method == "sessions.show"
            && c.params["focused"] == false));
        assert!(
            calls
                .iter()
                .any(|c| c.generation == 1 && c.terminal && c.method == "terminals.detach")
        );
        assert!(!calls.iter().any(|c| c.method == "terminals.kill"));

        // Stale generation open fails with conflict.
        let ch_stale = standard_linux_channel(2);
        assert_eq!(
            ws.open_with_channel(
                ch_stale,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 1 })
            ),
            Err(CONFLICT)
        );

        // Open generation 2, then hub disconnects -> one Closed push, zero cleanup RPCs, zero tail frames.
        let ch2 = standard_linux_channel(2);
        let opened2 = ws
            .open_with_channel(
                Arc::clone(&ch2) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", true),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 2 }),
            )
            .unwrap();

        // Tunnels target guard rejects caller-supplied hostId and resolves hub generation.
        assert_eq!(
            ws.validate_tunnels_target(&json!({
                "action": "tunnels",
                "workspaceId": opened2.workspace_id,
                "generation": 2,
                "hostId": "host-other",
                "op": "status"
            })),
            Err(UNEXPECTED_FIELD)
        );
        let target = ws
            .validate_tunnels_target(&json!({
                "action": "tunnels",
                "workspaceId": opened2.workspace_id,
                "generation": 2,
                "op": "status"
            }))
            .unwrap();
        assert_eq!(target.host_id, "host-linux");
        assert_eq!(target.hub_generation, 2);

        ch2.clear_calls();
        ch2.set_active(false);
        let disc = ws.on_hub_event(&HubEvent::Closed {
            generation: 2,
            host_id: Some("host-linux".to_owned()),
        });
        assert_eq!(disc.notifications.len(), 1);
        assert_eq!(
            disc.notifications[0].to_wire_value(),
            json!({
                "event": "closed",
                "workspaceId": opened2.workspace_id,
                "generation": 2,
                "reason": "host_disconnected"
            })
        );
        assert!(
            ch2.calls().is_empty(),
            "disconnect must send zero cleanup RPCs"
        );

        // Late event and late send produce zero tail frames.
        let late = ws.on_hub_event(&HubEvent::HostEvent {
            generation: 2,
            host_id: "host-linux".to_owned(),
            event: json!({ "type": "session.removed", "sessionId": "sess-linux-1" }),
        });
        assert!(late.notifications.is_empty());
        assert_eq!(
            ws.send(&json!({
                "action": "send",
                "workspaceId": opened2.workspace_id,
                "generation": 2,
                "request": { "v": 1, "id": 1, "op": "cancel" }
            })),
            Err(SESSION_CLOSED)
        );

        // Resync with failing unwatch reports safe cleanup_failed code.
        let ch3 = MockChannel::new("host-linux", 3, |method, _, _| match method {
            "projects.list" => Ok(
                json!([{ "name": "repo", "path": "/home/alice/repo", "missing": false, "pinnedAt": null, "archivedAt": null }]),
            ),
            "sessions.list" | "agents.list" | "files.watch" | "files.list" => Ok(json!([])),
            "files.unwatch" => Err(HubError::Rpc(PortError {
                code: PortErrorCode::Internal,
                message: "boom".to_owned(),
                log: None,
                data: None,
            })),
            _ => Ok(Value::Null),
        });
        let opened3 = ws
            .open_with_channel(
                Arc::clone(&ch3) as Arc<dyn WorkspaceRpcChannel>,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 3 }),
            )
            .unwrap();
        let _ = ws.send(&json!({
            "action": "send",
            "workspaceId": opened3.workspace_id,
            "generation": 3,
            "request": { "v": 1, "id": 0, "op": "service", "service": "files", "token": 1, "data": { "action": "list", "project": "/home/alice/repo" } }
        })).unwrap();
        let resync = ws.on_hub_event(&HubEvent::Resync {
            generation: 3,
            host_id: Some("host-linux".to_owned()),
        });
        assert_eq!(resync.cleanup_errors, vec![CLEANUP_FAILED]);
        assert_eq!(resync.notifications[0].to_wire_value()["event"], "resync");

        // close_all closes registry permanently.
        ws.close_all().unwrap();
        assert!(ws.is_closed());
        let ch4 = standard_linux_channel(4);
        assert_eq!(
            ws.open_with_channel(
                ch4,
                linux_caps("host-linux", false),
                &json!({ "action": "open", "hostId": "host-linux", "generation": 4 })
            ),
            Err(OPERATION_RESTRICTED)
        );
    }
}
