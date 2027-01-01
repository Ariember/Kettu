//! Resolution of authorized saved remote host records from `<profile>/remote/hosts.json`
//! into [`super::hub::SshHostHubConfig`] for native OpenSSH and local Windows WSL transports.
//!
//! Mirrors `src/remote-host/hosts.ts`, `src/shared/remote/hosts.ts`, `src/remote-host/client.ts`,
//! `native/desktop/preview/live-remote-hub.ts`, and `native/desktop/preview/live-hosts.ts`.
//! Only explicit binding changes write disk. New pairings bootstrap on a worker.

pub mod pair;
mod rows;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::transport::channel::KEY_LEN;
use crate::transport::session::{SessionConfig, normalize_device_name};

use super::channel::{ChannelTarget, LoopbackTarget, SshAuthMode, SshTarget, WslTarget};
use super::config::{is_blocked_executable_path, is_local_absolute_config_path};
use super::hub::{
    HubIdentity, ReconnectPolicy, SshHostHubConfig, decode_canonical_x25519_key, derive_host_id,
};
use super::keys::user_home_dir;
use super::known_hosts::{default_user_known_hosts_files, ssh_known_hosts_file};
#[cfg(windows)]
use super::vault::windows_path_nlink;
use super::vault::{
    is_regular_single_link_file, is_symlink_or_reparse, json_i64_opt, read_checked_file, utf16_len,
};
use super::wsl::parse_wsl_distro_name;

pub use rows::SavedRow;

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const NOT_FOUND: &str = "not_found";
const UNSUPPORTED_PLATFORM: &str = "unsupported_platform";
const UNSUPPORTED_OP: &str = "unsupported_op";
const UNSUPPORTED_VERSION: &str = "unsupported_version";
const REQUEST_FAILED: &str = "request_failed";
const HOST_START_FAILED: &str = "host_start_failed";

const HOSTS_SCHEMA_VERSION: i64 = 1;
const MAX_HOSTS_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_STORED_HOSTS: usize = 100;
const MAX_HOST_ADDRESSES: usize = 64;
const MAX_HOST_ALIASES: usize = 8;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
// Matches `SSH_TIMEOUT_MS` / `wslTimeoutMs` in `src/remote-host/client.ts`.
const SSH_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(45);
const APP_VERSION: &str = match option_env!("KETTU_APP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupMode {
    OnLaunch,
    OnDemand,
    Manual,
}

impl StartupMode {
    const fn as_wire(self) -> &'static str {
        match self {
            Self::OnLaunch => "on_launch",
            Self::OnDemand => "on_demand",
            Self::Manual => "manual",
        }
    }

    const fn auto_reconnect(self) -> bool {
        matches!(self, Self::OnLaunch)
    }
}

struct SavedSshRoute {
    target: String,
    port: u16,
    ssh_port: Option<u16>,
    identity_file: Option<String>,
    server_id: Option<String>,
    startup: StartupMode,
    idle_timeout_minutes: Option<u16>,
}

/// A locally selected vault entry, tied to a single paired daemon and SSH endpoint.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagedRoute {
    pub(super) profile: PathBuf,
    host_id: String,
    pub(super) server_id: String,
    pub(super) target: String,
    pub(super) ssh_port: u16,
    pub(super) daemon_port: u16,
}

impl std::fmt::Debug for ManagedRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ManagedRoute")
    }
}

impl ManagedRoute {
    pub(super) fn current(&self) -> Result<(), &'static str> {
        let rows = directory_records(&self.profile, cfg!(windows))?;
        let row = rows
            .iter()
            .find(|r| r.id == self.host_id)
            .ok_or("conflict")?;
        let SavedTransport::Ssh(route) = &row.transport else {
            return Err("conflict");
        };
        if route.server_id.as_deref() != Some(self.server_id.as_str())
            || route.target != self.target
            || route.ssh_port.unwrap_or(22) != self.ssh_port
            || route.port != self.daemon_port
            || route.identity_file.is_some()
        {
            return Err("conflict");
        }
        Ok(())
    }
}

fn valid_server_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Changes only the selected vault server of a previously displayed, paired SSH host.
pub fn bind_server(
    profile: &Path,
    shown: &SavedRow,
    server_id: Option<&str>,
    identity: HubIdentity,
) -> Result<(SavedRow, SshHostHubConfig), &'static str> {
    let path = profile.join("remote/hosts.json");
    validate_profile_dir(profile)?;
    let rows = directory_records(profile, cfg!(windows))?;
    let index = rows
        .iter()
        .position(|row| row.id == shown.id)
        .ok_or(NOT_FOUND)?;
    if &SavedRow::from_record(rows.into_iter().nth(index).ok_or(NOT_FOUND)?)? != shown {
        return Err("conflict");
    }
    let bytes = read_checked_file(&path, MAX_HOSTS_FILE_BYTES)?.ok_or(NOT_FOUND)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| INVALID_REQUEST)?;
    let mut doc: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| INVALID_REQUEST)?;
    let item = doc
        .get_mut("hosts")
        .and_then(|rows| rows.get_mut(index))
        .ok_or("conflict")?;
    let initial = parse_host_entry(item.as_object().ok_or(INVALID_REQUEST)?)?;
    if initial.removed
        || initial.id_mismatch
        || initial.has_unknown_fields
        || initial.has_relay
        || initial.has_account_binding
        || initial.has_direct_addresses
        || &SavedRow::from_record(initial)? != shown
    {
        return Err("conflict");
    }
    let ssh = item
        .get_mut("ssh")
        .and_then(Value::as_object_mut)
        .ok_or(OPERATION_RESTRICTED)?;
    if ssh.contains_key("identityFile") {
        return Err(OPERATION_RESTRICTED);
    }
    if let Some(id) = server_id {
        if !valid_server_id(id) {
            return Err(INVALID_REQUEST);
        }
        let port = parse_port(ssh.get("sshPort")).unwrap_or(22);
        super::probe::managed::validate_binding(profile, id, req_str(ssh, "target")?, port)?;
        ssh.insert("serverId".into(), Value::String(id.to_owned()));
    } else if ssh.remove("serverId").is_none() {
        return Err("conflict");
    }
    let updated = parse_host_entry(item.as_object().ok_or(INVALID_REQUEST)?)?;
    let config = build_config(
        profile,
        &updated,
        identity,
        cfg!(windows),
        user_home_dir().as_deref(),
    )?;
    let row = SavedRow::from_record(updated)?;
    let output = serde_json::to_vec_pretty(&doc).map_err(|_| INVALID_REQUEST)?;
    if output.len() as u64 > MAX_HOSTS_FILE_BYTES
        || read_checked_file(&path, MAX_HOSTS_FILE_BYTES)?.as_ref() != Some(&bytes)
    {
        return Err("conflict");
    }
    super::vault::write_file_atomic(&path, &output)?;
    Ok((row, config))
}

struct SavedWslRoute {
    distro: String,
    port: u16,
    startup: StartupMode,
    managed_run: bool,
}

enum SavedTransport {
    Ssh(SavedSshRoute),
    Wsl(SavedWslRoute),
    UnsupportedProvider,
}

struct SavedHostRecord {
    native_daemon: bool,
    id: String,
    public_key: [u8; KEY_LEN],
    id_mismatch: bool,
    name: Option<String>,
    system_name: Option<String>,
    display_name: Option<String>,
    platform: Option<String>,
    version: Option<String>,
    device_name: Option<String>,
    added_at: Option<i64>,
    last_online_at: Option<i64>,
    removed: bool,
    has_direct_addresses: bool,
    has_relay: bool,
    has_account_binding: bool,
    has_unknown_fields: bool,
    transport: SavedTransport,
}

struct LoadedSavedHosts {
    has_unknown_root_fields: bool,
    records: Vec<SavedHostRecord>,
}

/// Reads and preflight-validates the complete saved host set from `<profile>/remote/hosts.json`
/// in stored order without mutating disk, creating identities, or opening connections.
///
/// Fails closed with precise domain errors if ANY entry cannot be faithfully driven and projected
/// natively (unsupported provider/route/login, removed records, account bindings, unknown
/// features/fields, mismatched pins, or corrupt state). Never skips unsupported hosts.
pub fn directory(profile: &Path) -> Result<Vec<SavedRow>, &'static str> {
    directory_with_env(profile, cfg!(windows))
}

/// Lists validated, active, natively resolvable SSH and WSL host IDs from
/// `<profile>/remote/hosts.json` in stored order without mutating disk or spawning processes.
pub fn list(profile: &Path) -> Result<Vec<String>, &'static str> {
    list_with_env(profile, cfg!(windows))
}

/// Resolves one authorized saved SSH or WSL host record from `<profile>/remote/hosts.json`
/// into a pinned [`SshHostHubConfig`] ready for [`super::hub::SshHostHub::new`].
pub fn saved_config(
    profile: &Path,
    host_id: &str,
    identity: HubIdentity,
) -> Result<SshHostHubConfig, &'static str> {
    saved_config_with_env(
        profile,
        host_id,
        identity,
        cfg!(windows),
        user_home_dir().as_deref(),
    )
}

fn directory_with_env(profile: &Path, is_windows: bool) -> Result<Vec<SavedRow>, &'static str> {
    directory_records(profile, is_windows)?
        .into_iter()
        .map(SavedRow::from_record)
        .collect()
}

/// Project rows and pinned routes from the same read, before creating any key or connecting.
pub fn connections(
    profile: &Path,
    identity: Option<&HubIdentity>,
) -> Result<Vec<(SavedRow, SshHostHubConfig)>, &'static str> {
    let home = user_home_dir();
    directory_records(profile, cfg!(windows))?
        .into_iter()
        .map(|record| {
            let key = identity.ok_or(HOST_START_FAILED)?;
            let config = build_config(
                profile,
                &record,
                key.clone(),
                cfg!(windows),
                home.as_deref(),
            )?;
            Ok((SavedRow::from_record(record)?, config))
        })
        .collect()
}

fn directory_records(
    profile: &Path,
    is_windows: bool,
) -> Result<Vec<SavedHostRecord>, &'static str> {
    let loaded = load_saved_hosts(profile)?;
    if loaded.has_unknown_root_fields {
        return Err(UNSUPPORTED_VERSION);
    }
    let mut ssh_kh_checked = false;
    for record in &loaded.records {
        if record.id_mismatch || record.removed {
            return Err(OPERATION_RESTRICTED);
        }
        if record.has_unknown_fields {
            return Err(UNSUPPORTED_VERSION);
        }
        if record.has_direct_addresses || record.has_relay || record.has_account_binding {
            return Err(UNSUPPORTED_OP);
        }
        match &record.transport {
            SavedTransport::Ssh(ssh) => {
                if !ssh_kh_checked {
                    let kh_path = ssh_known_hosts_file(profile);
                    if check_regular_file_exists(&kh_path)?
                        && !normalize_local_path(&kh_path, cfg!(windows))
                            .is_some_and(|p| is_safe_known_hosts_path(&p, cfg!(windows)))
                    {
                        return Err(OPERATION_RESTRICTED);
                    }
                    ssh_kh_checked = true;
                }
                if parse_ssh_target(&ssh.target).is_none() {
                    return Err(UNSUPPORTED_OP);
                }
                if let Some(key_path) = ssh.identity_file.as_deref() {
                    let _ = validate_identity_file(key_path, is_windows)?;
                }
            }
            SavedTransport::Wsl(_) => {
                if !is_windows {
                    return Err(UNSUPPORTED_PLATFORM);
                }
            }
            SavedTransport::UnsupportedProvider => return Err(UNSUPPORTED_OP),
        }
    }
    Ok(loaded.records)
}

fn list_with_env(profile: &Path, is_windows: bool) -> Result<Vec<String>, &'static str> {
    let loaded = load_saved_hosts(profile)?;
    let mut ssh_kh_checked = false;
    let mut ids = Vec::new();
    for record in &loaded.records {
        if record.id_mismatch || record.removed {
            continue;
        }
        match &record.transport {
            SavedTransport::Ssh(ssh) => {
                if !ssh_kh_checked {
                    let _ = check_regular_file_exists(&ssh_known_hosts_file(profile))?;
                    ssh_kh_checked = true;
                }
                if parse_ssh_target(&ssh.target).is_some()
                    && ssh
                        .identity_file
                        .as_deref()
                        .is_none_or(|p| validate_identity_file(p, is_windows).is_ok())
                {
                    ids.push(record.id.clone());
                }
            }
            SavedTransport::Wsl(_) if is_windows => ids.push(record.id.clone()),
            _ => {}
        }
    }
    Ok(ids)
}

fn saved_config_with_env(
    profile: &Path,
    host_id: &str,
    identity: HubIdentity,
    is_windows: bool,
    home_dir: Option<&Path>,
) -> Result<SshHostHubConfig, &'static str> {
    validate_profile_dir(profile)?;
    if host_id.len() != 32
        || !host_id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || identity.public_key() == &[0u8; KEY_LEN]
    {
        return Err(INVALID_REQUEST);
    }
    let loaded = load_saved_hosts(profile)?;
    let record = loaded
        .records
        .iter()
        .find(|e| !e.id_mismatch && e.id == host_id)
        .ok_or(NOT_FOUND)?;
    build_config(profile, record, identity, is_windows, home_dir)
}

fn load_saved_hosts(profile: &Path) -> Result<LoadedSavedHosts, &'static str> {
    validate_profile_dir(profile)?;
    let remote_dir = profile.join("remote");
    match fs::symlink_metadata(&remote_dir) {
        Ok(m) if is_symlink_or_reparse(&m) || !m.is_dir() => return Err(OPERATION_RESTRICTED),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedSavedHosts {
                has_unknown_root_fields: false,
                records: Vec::new(),
            });
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return Err(OPERATION_RESTRICTED);
        }
        Err(_) => return Err(REQUEST_FAILED),
    }
    let _ = check_regular_file_exists(&remote_dir.join("hosts.json.tmp"))?;
    let Some(bytes) = read_checked_file(&remote_dir.join("hosts.json"), MAX_HOSTS_FILE_BYTES)?
    else {
        return Ok(LoadedSavedHosts {
            has_unknown_root_fields: false,
            records: Vec::new(),
        });
    };
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let doc: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
        .map_err(|_| REQUEST_FAILED)?;
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    match json_i64_opt(obj.get("version")) {
        Some(HOSTS_SCHEMA_VERSION) => {}
        Some(v) if v > HOSTS_SCHEMA_VERSION => return Err(UNSUPPORTED_VERSION),
        _ => return Err(REQUEST_FAILED),
    }
    let has_unknown_root_fields = obj
        .keys()
        .any(|k| !matches!(k.as_str(), "version" | "hosts"));
    let items = obj
        .get("hosts")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if items.len() > MAX_STORED_HOSTS {
        return Err(REQUEST_FAILED);
    }
    let mut seen_ids = HashSet::with_capacity(items.len());
    let mut records = Vec::with_capacity(items.len());
    for item in items {
        let record = parse_host_entry(item.as_object().ok_or(REQUEST_FAILED)?)?;
        if !record.id_mismatch && !seen_ids.insert(record.id.clone()) {
            return Err(REQUEST_FAILED);
        }
        records.push(record);
    }
    Ok(LoadedSavedHosts {
        has_unknown_root_fields,
        records,
    })
}

fn req_str<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a str, &'static str> {
    map.get(key).and_then(Value::as_str).ok_or(REQUEST_FAILED)
}

fn is_hex_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_alias_control(c: char) -> bool {
    matches!(c as u32, 0x00..=0x1f | 0x7f..=0x9f)
}

fn is_host_alias(value: &str) -> bool {
    !value.is_empty()
        && utf16_len(value) <= 256
        && !value.trim().is_empty()
        && !value.chars().any(is_alias_control)
}

fn parse_timestamp(value: &Value) -> Option<i64> {
    json_i64_opt(Some(value)).filter(|ts| (0..=MAX_SAFE_INTEGER).contains(ts))
}

fn is_known_host_key(key: &str) -> bool {
    matches!(
        key,
        "id" | "publicKey"
            | "nativeDaemon"
            | "name"
            | "systemName"
            | "deviceId"
            | "displayName"
            | "platform"
            | "version"
            | "addresses"
            | "deviceName"
            | "addedAt"
            | "lastOnlineAt"
            | "removed"
            | "provider"
            | "ssh"
            | "wsl"
            | "relay"
            | "relayRoute"
            | "account"
            | "otherAccount"
            | "clientId"
            | "aliases"
    )
}

fn parse_host_entry(host: &Map<String, Value>) -> Result<SavedHostRecord, &'static str> {
    let id = req_str(host, "id")?;
    if !is_hex_id(id) {
        return Err(REQUEST_FAILED);
    }
    let public_key =
        decode_canonical_x25519_key(req_str(host, "publicKey")?).ok_or(REQUEST_FAILED)?;
    let id_mismatch = derive_host_id(&public_key) != id;
    let removed = match host.get("removed") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(REQUEST_FAILED),
    };
    let ok = |k: &str, max: usize, no_ws: bool| {
        host.get(k).is_none_or(|v| {
            v.as_str().is_some_and(|s| {
                !s.is_empty()
                    && utf16_len(s) <= max
                    && !s
                        .chars()
                        .any(|c| c.is_control() || (no_ws && c.is_whitespace()))
            })
        })
    };
    let name = match host.get("name") {
        None => None,
        Some(Value::String(s)) if !s.is_empty() && utf16_len(s) <= 256 && !s.contains('\0') => {
            Some(s.clone())
        }
        Some(_) => return Err(REQUEST_FAILED),
    };
    let system_name = match host.get("systemName") {
        None => None,
        Some(Value::String(s)) if is_host_alias(s) => Some(s.clone()),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let display_name = match host.get("displayName") {
        None => None,
        Some(Value::String(s))
            if normalize_device_name(s).as_deref() == Some(s.as_str())
                && !s.chars().any(is_alias_control) =>
        {
            Some(s.clone())
        }
        Some(_) => return Err(REQUEST_FAILED),
    };
    if host
        .get("deviceId")
        .is_some_and(|v| !v.as_str().is_some_and(is_hex_id))
    {
        return Err(REQUEST_FAILED);
    }
    let has_direct_addresses = match host.get("addresses") {
        None => false,
        Some(Value::Array(addrs)) if addrs.len() <= MAX_HOST_ADDRESSES => !addrs.is_empty(),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let added_at = match host.get("addedAt") {
        None => None,
        Some(v) => Some(parse_timestamp(v).ok_or(REQUEST_FAILED)?),
    };
    let last_online_at = match host.get("lastOnlineAt") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_timestamp(v).ok_or(REQUEST_FAILED)?),
    };
    if let Some(aliases) = host.get("aliases") {
        let items = aliases.as_array().ok_or(REQUEST_FAILED)?;
        if items.len() > MAX_HOST_ALIASES
            || !items
                .iter()
                .all(|item| item.as_str().is_some_and(is_host_alias))
        {
            return Err(REQUEST_FAILED);
        }
    }
    let account_ok = host.get("account").is_none_or(Value::is_null) || ok("account", 128, true);
    if !(ok("platform", 64, false)
        && ok("version", 64, false)
        && account_ok
        && ok("otherAccount", 128, true)
        && ok("clientId", 128, true))
    {
        return Err(REQUEST_FAILED);
    }
    let platform = host
        .get("platform")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let version = host
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let device_name = match host.get("deviceName") {
        None => None,
        Some(Value::String(raw))
            if raw.trim() == raw && normalize_device_name(raw).as_deref() == Some(raw.as_str()) =>
        {
            Some(raw.clone())
        }
        Some(_) => return Err(REQUEST_FAILED),
    };
    let has_relay = host.contains_key("relay") || host.contains_key("relayRoute");
    let has_account_binding = host.get("account").is_some_and(|v| !v.is_null())
        || host.contains_key("otherAccount")
        || host.contains_key("clientId");
    let has_unknown_fields = host.keys().any(|k| !is_known_host_key(k));
    let transport = match (host.get("provider"), host.get("ssh"), host.get("wsl")) {
        (Some(v), _, _) if !v.is_string() => SavedTransport::UnsupportedProvider,
        (_, Some(_), Some(_)) | (_, None, None) => SavedTransport::UnsupportedProvider,
        (p, Some(Value::Object(ssh)), None) => {
            if p.and_then(Value::as_str).is_some_and(|s| s != "ssh") {
                SavedTransport::UnsupportedProvider
            } else {
                parse_ssh_route(ssh)?
            }
        }
        (p, None, Some(Value::Object(wsl))) => {
            if p.and_then(Value::as_str).is_some_and(|s| s != "wsl") {
                SavedTransport::UnsupportedProvider
            } else {
                parse_wsl_route(wsl)?
            }
        }
        _ => return Err(REQUEST_FAILED),
    };
    Ok(SavedHostRecord {
        native_daemon: match host.get("nativeDaemon") {
            None => false,
            Some(Value::Bool(value)) => *value,
            _ => return Err(REQUEST_FAILED),
        },
        id: id.to_owned(),
        public_key,
        id_mismatch,
        name,
        system_name,
        display_name,
        platform,
        version,
        device_name,
        added_at,
        last_online_at,
        removed,
        has_direct_addresses,
        has_relay,
        has_account_binding,
        has_unknown_fields,
        transport,
    })
}

fn parse_ssh_route(ssh: &Map<String, Value>) -> Result<SavedTransport, &'static str> {
    // Guard unknown route keys (such as future credential/auth/provider extensions) preflight.
    if ssh.keys().any(|k| {
        !matches!(
            k.as_str(),
            "target"
                | "port"
                | "sshPort"
                | "identityFile"
                | "startup"
                | "idleTimeoutMinutes"
                | "serverId"
        )
    }) {
        return Ok(SavedTransport::UnsupportedProvider);
    }
    let raw_target = req_str(ssh, "target")?;
    if !is_kept_ssh_target_text(raw_target) {
        return Err(REQUEST_FAILED);
    }
    let port = parse_port(ssh.get("port")).ok_or(REQUEST_FAILED)?;
    let ssh_port = ssh
        .get("sshPort")
        .map(|v| parse_port(Some(v)).ok_or(REQUEST_FAILED))
        .transpose()?;
    let identity_file = match ssh.get("identityFile") {
        None => None,
        Some(Value::String(s))
            if !s.is_empty()
                && s.trim() == s
                && utf16_len(s) <= 1_024
                && !s.chars().any(char::is_control) =>
        {
            Some(s.clone())
        }
        Some(_) => return Err(REQUEST_FAILED),
    };
    let server_id = match ssh.get("serverId") {
        Some(Value::String(id))
            if valid_server_id(id) && identity_file.is_none() && raw_target.contains('@') =>
        {
            Some(id.clone())
        }
        Some(_) => return Err(OPERATION_RESTRICTED),
        None => None,
    };
    let startup = ssh.get("startup").map_or(Ok(StartupMode::OnLaunch), |v| {
        parse_startup_mode(v).ok_or(REQUEST_FAILED)
    })?;
    let idle_timeout_minutes = match ssh.get("idleTimeoutMinutes") {
        None => None,
        Some(v) => Some(
            json_i64_opt(Some(v))
                .filter(|m| (0..=1_440).contains(m))
                .map(|m| m as u16)
                .ok_or(REQUEST_FAILED)?,
        ),
    };
    Ok(SavedTransport::Ssh(SavedSshRoute {
        target: raw_target.to_owned(),
        port,
        ssh_port,
        identity_file,
        server_id,
        startup,
        idle_timeout_minutes,
    }))
}

fn parse_wsl_route(wsl: &Map<String, Value>) -> Result<SavedTransport, &'static str> {
    if wsl
        .keys()
        .any(|k| !matches!(k.as_str(), "distro" | "port" | "startup" | "managedRun"))
    {
        return Ok(SavedTransport::UnsupportedProvider);
    }
    let raw_distro = req_str(wsl, "distro")?;
    let distro = parse_wsl_distro_name(raw_distro).ok_or(REQUEST_FAILED)?;
    if distro != raw_distro {
        return Err(REQUEST_FAILED);
    }
    let managed_run = match wsl.get("managedRun") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(REQUEST_FAILED),
    };
    Ok(SavedTransport::Wsl(SavedWslRoute {
        distro,
        port: parse_port(wsl.get("port")).ok_or(REQUEST_FAILED)?,
        startup: wsl
            .get("startup")
            .and_then(parse_startup_mode)
            .ok_or(REQUEST_FAILED)?,
        managed_run,
    }))
}

fn build_config(
    profile: &Path,
    record: &SavedHostRecord,
    identity: HubIdentity,
    is_windows: bool,
    home_dir: Option<&Path>,
) -> Result<SshHostHubConfig, &'static str> {
    if record.removed {
        return Err(OPERATION_RESTRICTED);
    }
    let (target, port, auto_reconnect) = match &record.transport {
        SavedTransport::Ssh(ssh) => {
            let mut ssh_target =
                SshTarget::new(parse_ssh_target(&ssh.target).ok_or(UNSUPPORTED_OP)?);
            ssh_target.ssh_port = ssh.ssh_port;
            if let Some(raw_key) = ssh.identity_file.as_deref() {
                let checked = validate_identity_file(raw_key, is_windows)?;
                ssh_target.identity_file = Some(checked.clone());
                ssh_target.auth = SshAuthMode::AuthorizedKeyFile { path: checked };
            }
            if let Some(server_id) = &ssh.server_id {
                ssh_target.auth = SshAuthMode::Managed(ManagedRoute {
                    profile: profile.to_owned(),
                    host_id: record.id.clone(),
                    target: ssh.target.clone(),
                    server_id: server_id.clone(),
                    ssh_port: ssh.ssh_port.unwrap_or(22),
                    daemon_port: ssh.port,
                });
            } else {
                ssh_target.user_known_hosts_files =
                    resolve_known_hosts_files(profile, is_windows, home_dir)?;
            }
            (
                ChannelTarget::Ssh(ssh_target),
                ssh.port,
                ssh.startup.auto_reconnect(),
            )
        }
        SavedTransport::Wsl(wsl) => {
            if !is_windows {
                return Err(UNSUPPORTED_PLATFORM);
            }
            (
                ChannelTarget::Wsl(WslTarget {
                    legacy_bridge: !record.native_daemon,
                    ..WslTarget::new(wsl.distro.clone())
                }),
                wsl.port,
                wsl.startup.auto_reconnect(),
            )
        }
        SavedTransport::UnsupportedProvider => return Err(UNSUPPORTED_OP),
    };
    let loopback = LoopbackTarget::ipv4(port).map_err(|_| INVALID_REQUEST)?;
    let device_name = record.device_name.clone().unwrap_or_else(|| {
        let env_key = if cfg!(windows) {
            "COMPUTERNAME"
        } else {
            "HOSTNAME"
        };
        std::env::var(env_key)
            .ok()
            .as_deref()
            .and_then(normalize_device_name)
            .unwrap_or_else(|| "Oinas".to_owned())
    });
    let mut session = SessionConfig::desktop(APP_VERSION, client_platform(is_windows), device_name);
    // Side browser is out of scope for GPUI desktop; native SSH/WSL never uses relays.
    session.browser_feature = false;
    session.regions_channel = false;
    // A fresh connection can wake a native daemon after a reboot. A reconnect
    // must never re-register a revoked device. Managed routes only allow -W.
    let mut config = if record.native_daemon
        && !matches!(&target, ChannelTarget::Ssh(s) if matches!(&s.auth, SshAuthMode::Managed(_)))
    {
        SshHostHubConfig::bootstrap(target, identity, session, None, Some(record.public_key))
    } else {
        SshHostHubConfig::direct(target, loopback, identity, record.public_key, session)
    };
    config.reconnect = ReconnectPolicy {
        auto_reconnect,
        handshake_timeout: SSH_HANDSHAKE_TIMEOUT,
        ..ReconnectPolicy::default()
    };
    Ok(config)
}

fn resolve_known_hosts_files(
    profile: &Path,
    is_windows: bool,
    home_dir: Option<&Path>,
) -> Result<Vec<PathBuf>, &'static str> {
    let kettu_kh = ssh_known_hosts_file(profile);
    if !check_regular_file_exists(&kettu_kh)? {
        return Ok(Vec::new());
    }
    let clean_kettu = normalize_local_path(&kettu_kh, cfg!(windows))
        .filter(|p| is_safe_known_hosts_path(p, cfg!(windows)))
        .ok_or(OPERATION_RESTRICTED)?;
    let mut files = Vec::new();
    if let Some(home) = home_dir {
        for candidate in default_user_known_hosts_files(home) {
            if let Some(clean) = normalize_local_path(&candidate, is_windows)
                && is_safe_known_hosts_path(&clean, is_windows)
                && !files.contains(&clean)
            {
                files.push(clean);
            }
        }
    }
    if !files.contains(&clean_kettu) {
        files.push(clean_kettu);
    }
    Ok(files)
}

fn validate_profile_dir(profile: &Path) -> Result<(), &'static str> {
    let clean = normalize_local_path(profile, cfg!(windows)).ok_or(OPERATION_RESTRICTED)?;
    let raw = clean.to_str().ok_or(OPERATION_RESTRICTED)?;
    if !profile.is_absolute()
        || raw.trim().is_empty()
        || raw.chars().any(char::is_control)
        || profile
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || !is_local_absolute_config_path(raw, cfg!(windows))
    {
        return Err(OPERATION_RESTRICTED);
    }
    match fs::symlink_metadata(profile) {
        Ok(m) if !is_symlink_or_reparse(&m) && m.is_dir() => Ok(()),
        _ => Err(OPERATION_RESTRICTED),
    }
}

fn check_regular_file_exists(path: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            #[cfg(windows)]
            if windows_path_nlink(path) != Some(1) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Err(OPERATION_RESTRICTED),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn normalize_local_path(path: &Path, windows: bool) -> Option<PathBuf> {
    let raw = path.to_str()?;
    let stripped = match raw.strip_prefix(r"\\?\") {
        Some(rest) if windows && is_local_absolute_config_path(rest, true) => rest,
        _ => raw,
    };
    Some(PathBuf::from(stripped))
}

fn is_safe_known_hosts_path(path: &Path, is_windows: bool) -> bool {
    path.to_str().is_some_and(|raw| {
        !raw.is_empty()
            && raw.trim() == raw
            && !raw.chars().any(char::is_control)
            && !["none", "/dev/null", "nul"]
                .iter()
                .any(|b| raw.eq_ignore_ascii_case(b))
            && !path.components().any(|c| matches!(c, Component::ParentDir))
            && is_local_absolute_config_path(raw, is_windows)
    })
}

fn validate_identity_file(raw: &str, is_windows: bool) -> Result<String, &'static str> {
    let has_parent = raw
        .split(|c| c == '/' || (is_windows && c == '\\'))
        .any(|s| s == "..");
    if raw.is_empty()
        || raw.trim() != raw
        || utf16_len(raw) > 1_024
        || raw.chars().any(char::is_control)
        || !is_local_absolute_config_path(raw, is_windows)
        || has_parent
        || (is_windows && raw.len() > 2 && raw[2..].contains(':'))
        || is_blocked_executable_path(raw, is_windows)
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(raw.to_owned())
}

fn parse_port(value: Option<&Value>) -> Option<u16> {
    json_i64_opt(value)
        .filter(|p| (1..=65_535).contains(p))
        .map(|p| p as u16)
}

fn parse_startup_mode(value: &Value) -> Option<StartupMode> {
    match value.as_str()? {
        "on_launch" => Some(StartupMode::OnLaunch),
        "on_demand" => Some(StartupMode::OnDemand),
        "manual" => Some(StartupMode::Manual),
        _ => None,
    }
}

fn is_kept_ssh_target_text(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && utf16_len(value) <= 255
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c as u32, 0x00..=0x1f | 0x7f))
}

fn parse_ssh_target(value: &str) -> Option<String> {
    if !is_kept_ssh_target_text(value) {
        return None;
    }
    if value
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ssh://"))
    {
        let addr = value[6..].strip_suffix('/').unwrap_or(&value[6..]);
        let at = addr.rfind('@');
        if at == Some(0)
            || addr.contains(['/', '?', '#'])
            || at.is_some_and(|i| addr[..i].contains(':'))
        {
            return None;
        }
        let host = at.map_or(addr, |i| &addr[i + 1..]);
        let ok_port = |p: &str| {
            !p.is_empty()
                && !p.starts_with('0')
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|n| n >= 1)
        };
        let valid = match host.strip_prefix('[') {
            Some(r) => r.split_once(']').is_some_and(|(inner, tail)| {
                !inner.is_empty()
                    && !inner.contains(['[', ']'])
                    && (tail.is_empty() || tail.strip_prefix(':').is_some_and(ok_port))
            }),
            None if host.contains(['[', ']']) => false,
            None => host
                .split_once(':')
                .map_or(!host.is_empty(), |(h, p)| !h.is_empty() && ok_port(p)),
        };
        return valid.then(|| value.to_owned());
    }
    let at = value.rfind('@');
    if at == Some(0) {
        return None;
    }
    let (user_prefix, host) = at.map_or(("", value), |i| (&value[..=i], &value[i + 1..]));
    if host.contains(['[', ']']) {
        let inner = host.strip_prefix('[').and_then(|s| s.strip_suffix(']'))?;
        return (!inner.is_empty()
            && !inner.contains(['[', ']', '/', '?', '#'])
            && inner.contains(':'))
        .then(|| format!("{user_prefix}{inner}"));
    }
    (!host.is_empty()
        && !host.starts_with('/')
        && (!host.starts_with(':') || host.starts_with("::")))
    .then(|| value.to_owned())
}

const fn client_platform(is_windows: bool) -> &'static str {
    match is_windows {
        true => "Windows",
        false if cfg!(target_os = "macos") => "macOS",
        false if cfg!(target_os = "linux") => "Linux",
        false => std::env::consts::OS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::json;
    use tempfile::tempdir;

    use crate::desktop::ssh::channel::{ConnectMode, LoopbackHost};
    use crate::desktop::ssh::hub::SshHostHub;
    use crate::transport::channel::StaticKeypair;

    fn test_identity(seed: u8) -> HubIdentity {
        HubIdentity::from_private_bytes([seed; KEY_LEN]).expect("valid x25519 private key")
    }

    fn host_key_and_id(seed: u8) -> ([u8; KEY_LEN], String, String) {
        let kp = StaticKeypair::from_private([seed; KEY_LEN]).expect("valid x25519 keypair");
        let pub_bytes = *kp.public_key();
        let pub_b64 = STANDARD.encode(pub_bytes);
        let id = derive_host_id(&pub_bytes);
        (pub_bytes, pub_b64, id)
    }

    fn write_hosts_json(profile: &Path, doc: &Value) {
        let remote = profile.join("remote");
        fs::create_dir_all(&remote).expect("create remote dir");
        fs::write(
            remote.join("hosts.json"),
            serde_json::to_vec_pretty(doc).expect("serialize hosts.json"),
        )
        .expect("write hosts.json");
    }

    fn sample_identity_file(is_windows: bool) -> &'static str {
        if is_windows {
            r"C:\Users\alice\.ssh\id_ed25519"
        } else {
            "/home/alice/.ssh/id_ed25519"
        }
    }

    #[test]
    fn managed_target_keeps_utf8_usernames_at_the_scheme_boundary() {
        let target = "alice\u{6797}@host";
        assert_eq!(parse_ssh_target(target).as_deref(), Some(target));
    }

    #[test]
    fn resolves_saved_ssh_host_with_pins_descriptor_and_hub_preflight() {
        let dir = tempdir().expect("tempdir");
        let (host_pub, host_b64, host_id) = host_key_and_id(11);
        let key_path = sample_identity_file(cfg!(windows));

        write_hosts_json(
            dir.path(),
            &json!({
                "version": 1,
                "hosts": [
                    {
                        "id": host_id,
                        "publicKey": host_b64,
                        "name": "Build Server",
                        "platform": "linux",
                        "version": "0.1.10",
                        "addresses": [],
                        "deviceName": "Workstation",
                        "addedAt": 1_700_000_000_000u64,
                        "lastOnlineAt": 1_700_000_100_000u64,
                        "removed": false,
                        "ssh": {
                            "target": "alice@build-box",
                            "port": 47821,
                            "sshPort": 2222,
                            "identityFile": key_path,
                            "startup": "on_launch",
                            "idleTimeoutMinutes": 0
                        }
                    }
                ]
            }),
        );

        assert_eq!(list(dir.path()), Ok(vec![host_id.clone()]));

        let identity = test_identity(1);
        let expected_device_id = identity.device_id().to_owned();
        let cfg = saved_config(dir.path(), &host_id, identity).expect("saved ssh config");

        assert_eq!(cfg.expected_host_public_key, Some(host_pub));
        assert_eq!(cfg.identity.device_id(), expected_device_id);
        assert_eq!(
            cfg.mode,
            ConnectMode::Direct {
                target: LoopbackTarget {
                    host: LoopbackHost::Ipv4,
                    port: 47821,
                }
            }
        );
        match &cfg.target {
            ChannelTarget::Ssh(ssh) => {
                assert_eq!(ssh.target, "alice@build-box");
                assert_eq!(ssh.ssh_port, Some(2222));
                assert_eq!(ssh.identity_file.as_deref(), Some(key_path));
                assert_eq!(
                    ssh.auth,
                    SshAuthMode::AuthorizedKeyFile {
                        path: key_path.to_owned()
                    }
                );
                assert!(ssh.user_known_hosts_files.is_empty());
                assert!(ssh.program.is_none());
            }
            other => panic!("expected SSH target, got {other:?}"),
        }
        assert_eq!(cfg.session.client.kind, "desktop");
        assert_eq!(cfg.session.client.version, APP_VERSION);
        assert_eq!(cfg.session.client.platform, client_platform(cfg!(windows)));
        assert_eq!(cfg.session.device_name, "Workstation");
        assert!(!cfg.session.browser_feature);
        assert!(!cfg.session.regions_channel);
        assert_eq!(cfg.session.account_id, None);
        assert!(cfg.reconnect.auto_reconnect);
        assert_eq!(cfg.reconnect.handshake_timeout, SSH_HANDSHAKE_TIMEOUT);

        // Debug representation must never leak key paths or base64 key material.
        let debug_text = format!("{cfg:?}");
        assert!(!debug_text.contains(key_path));
        assert!(!debug_text.contains(&host_b64));

        // Resulting config passes SshHostHub::new preflight with zero side effects.
        let hub = SshHostHub::new(cfg).expect("hub preflight accepts saved ssh config");
        assert_eq!(hub.host_id().as_deref(), Some(host_id.as_str()));
        assert!(!hub.is_online());
    }

    #[test]
    fn resolves_ssh_config_or_agent_ipv6_and_attaches_profile_known_hosts() {
        let dir = tempdir().expect("tempdir");
        let (_, host_b64, host_id) = host_key_and_id(12);
        let remote = dir.path().join("remote");
        fs::create_dir_all(&remote).expect("create remote dir");
        // Leading UTF-8 BOM is accepted without modifying disk.
        let body = format!(
            "\u{feff}{}",
            json!({
                "version": 1,
                "hosts": [
                    {
                        "id": host_id,
                        "publicKey": host_b64,
                        "removed": false,
                        "ssh": {
                            "target": "alice@[::1]",
                            "port": 44100,
                            "startup": "on_demand",
                            "idleTimeoutMinutes": 10
                        }
                    }
                ]
            })
        );
        fs::write(remote.join("hosts.json"), body.as_bytes()).expect("write hosts.json");

        let kettu_kh = ssh_known_hosts_file(dir.path());
        fs::write(&kettu_kh, "").expect("write empty profile known_hosts");
        let fake_home = dir.path().join("fake-home");

        let cfg = saved_config_with_env(
            dir.path(),
            &host_id,
            test_identity(2),
            cfg!(windows),
            Some(&fake_home),
        )
        .expect("saved ssh config with known_hosts");

        assert!(!cfg.reconnect.auto_reconnect);
        assert!(!cfg.session.device_name.is_empty());
        match &cfg.target {
            ChannelTarget::Ssh(ssh) => {
                assert_eq!(ssh.target, "alice@::1");
                assert_eq!(ssh.ssh_port, None);
                assert_eq!(ssh.identity_file, None);
                assert_eq!(ssh.auth, SshAuthMode::ConfigOrAgent);
                assert_eq!(ssh.user_known_hosts_files.len(), 3);
                assert_eq!(
                    ssh.user_known_hosts_files[0],
                    normalize_local_path(
                        &fake_home.join(".ssh").join("known_hosts"),
                        cfg!(windows)
                    )
                    .unwrap()
                );
                assert_eq!(
                    ssh.user_known_hosts_files[1],
                    normalize_local_path(
                        &fake_home.join(".ssh").join("known_hosts2"),
                        cfg!(windows),
                    )
                    .unwrap()
                );
                assert_eq!(
                    ssh.user_known_hosts_files[2],
                    normalize_local_path(&kettu_kh, cfg!(windows)).unwrap()
                );
            }
            other => panic!("expected SSH target, got {other:?}"),
        }

        let hub = SshHostHub::new(cfg).expect("hub preflight accepts config with known_hosts");
        assert_eq!(hub.host_id().as_deref(), Some(host_id.as_str()));
    }

    #[test]
    fn resolves_saved_wsl_host_on_windows_and_guards_non_windows_preflight() {
        let dir = tempdir().expect("tempdir");
        let (wsl_pub, wsl_b64, wsl_id) = host_key_and_id(21);

        write_hosts_json(
            dir.path(),
            &json!({
                "version": 1,
                "hosts": [
                    {
                        "id": wsl_id,
                        "publicKey": wsl_b64,
                        "name": "Ubuntu",
                        "platform": "linux",
                        "version": "0.1.10",
                        "addresses": [],
                        "deviceName": "DeskPC",
                        "addedAt": 1_700_000_000_000u64,
                        "lastOnlineAt": null,
                        "removed": false,
                        "wsl": {
                            "distro": "Ubuntu-24.04",
                            "port": 49123,
                            "startup": "manual",
                            "managedRun": true
                        }
                    }
                ]
            }),
        );

        assert_eq!(list_with_env(dir.path(), true), Ok(vec![wsl_id.clone()]));
        let cfg = saved_config_with_env(dir.path(), &wsl_id, test_identity(3), true, None)
            .expect("windows wsl config");
        assert_eq!(cfg.expected_host_public_key, Some(wsl_pub));
        assert_eq!(
            cfg.mode,
            ConnectMode::Direct {
                target: LoopbackTarget {
                    host: LoopbackHost::Ipv4,
                    port: 49123,
                }
            }
        );
        assert_eq!(
            cfg.target,
            ChannelTarget::Wsl(WslTarget {
                legacy_bridge: true,
                ..WslTarget::new("Ubuntu-24.04")
            })
        );
        assert_eq!(cfg.session.device_name, "DeskPC");
        assert_eq!(cfg.session.client.platform, "Windows");
        assert!(!cfg.session.browser_feature);
        assert!(!cfg.reconnect.auto_reconnect);

        #[cfg(windows)]
        {
            assert_eq!(list(dir.path()), Ok(vec![wsl_id.clone()]));
            let native_cfg =
                saved_config(dir.path(), &wsl_id, test_identity(3)).expect("native wsl config");
            let hub = SshHostHub::new(native_cfg).expect("hub preflight accepts saved wsl config");
            assert_eq!(hub.host_id().as_deref(), Some(wsl_id.as_str()));
        }

        // Non-Windows target guards WSL preflight and excludes WSL from list.
        assert_eq!(list_with_env(dir.path(), false), Ok(Vec::new()));
        assert_eq!(
            saved_config_with_env(dir.path(), &wsl_id, test_identity(3), false, None).unwrap_err(),
            UNSUPPORTED_PLATFORM
        );
        write_hosts_json(
            dir.path(),
            &json!({"version":1,"hosts":[{
                "id":wsl_id,"publicKey":wsl_b64,"nativeDaemon":true,
                "wsl":{"distro":"Ubuntu-24.04","port":49123,"startup":"manual","managedRun":true}
            }]}),
        );
        let native =
            saved_config_with_env(dir.path(), &wsl_id, test_identity(3), true, None).unwrap();
        assert_eq!(native.expected_host_public_key, Some(wsl_pub));
        assert_eq!(
            native.target,
            ChannelTarget::Wsl(WslTarget::new("Ubuntu-24.04"))
        );
        assert_eq!(
            native.mode,
            ConnectMode::Bootstrap {
                device: None,
                expected_public_key: Some(wsl_b64)
            }
        );
    }

    #[test]
    fn guards_unsupported_providers_removed_mismatched_pins_and_invalid_handles() {
        let dir = tempdir().expect("tempdir");
        let (_, ok_b64, ok_id) = host_key_and_id(31);
        let (_, direct_b64, direct_id) = host_key_and_id(32);
        let (_, dual_b64, dual_id) = host_key_and_id(33);
        let (_, ext_b64, ext_id) = host_key_and_id(34);
        let (_, legacy_b64, legacy_id) = host_key_and_id(35);
        let (_, removed_b64, removed_id) = host_key_and_id(36);
        let (_, tampered_b64, _) = host_key_and_id(37);
        let (_, _, wrong_id) = host_key_and_id(38);
        let (_, _, unknown_id) = host_key_and_id(39);

        write_hosts_json(
            dir.path(),
            &json!({
                "version": 1,
                "hosts": [
                    {
                        "id": ok_id,
                        "publicKey": ok_b64,
                        "removed": false,
                        "ssh": { "target": "dev-box", "port": 47001 }
                    },
                    {
                        "id": direct_id,
                        "publicKey": direct_b64,
                        "addresses": [{ "host": "192.168.1.50", "port": 47002 }],
                        "removed": false
                    },
                    {
                        "id": dual_id,
                        "publicKey": dual_b64,
                        "removed": false,
                        "ssh": { "target": "dual-box", "port": 47003 },
                        "wsl": { "distro": "Ubuntu", "port": 47003, "startup": "on_launch" }
                    },
                    {
                        "id": ext_id,
                        "publicKey": ext_b64,
                        "removed": false,
                        "ssh": {
                            "target": "cred-box",
                            "port": 47004,
                            "password": "secret-password"
                        }
                    },
                    {
                        "id": legacy_id,
                        "publicKey": legacy_b64,
                        "removed": false,
                        "ssh": { "target": "ssh://alice@dev-box/path", "port": 47005 }
                    },
                    {
                        "id": removed_id,
                        "publicKey": removed_b64,
                        "removed": true,
                        "ssh": { "target": "old-box", "port": 47006 }
                    },
                    {
                        "id": wrong_id,
                        "publicKey": tampered_b64,
                        "removed": false,
                        "ssh": { "target": "spoof-box", "port": 47007 }
                    }
                ]
            }),
        );

        assert_eq!(list(dir.path()), Ok(vec![ok_id.clone()]));
        assert!(saved_config(dir.path(), &ok_id, test_identity(4)).is_ok());

        for unsupported in [&direct_id, &dual_id, &ext_id, &legacy_id] {
            assert_eq!(
                saved_config(dir.path(), unsupported, test_identity(4)).unwrap_err(),
                UNSUPPORTED_OP
            );
        }
        assert_eq!(
            saved_config(dir.path(), &removed_id, test_identity(4)).unwrap_err(),
            OPERATION_RESTRICTED
        );
        assert_eq!(
            saved_config(dir.path(), &wrong_id, test_identity(4)).unwrap_err(),
            NOT_FOUND
        );
        assert_eq!(
            saved_config(dir.path(), &unknown_id, test_identity(4)).unwrap_err(),
            NOT_FOUND
        );

        for bad_id in [
            "",
            "*",
            "all",
            "../hosts",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef",
            "0123456789abcdef0123456789abcdef ",
            "0123456789abcdef0123456789abcde\n",
        ] {
            assert_eq!(
                saved_config(dir.path(), bad_id, test_identity(4)).unwrap_err(),
                INVALID_REQUEST,
                "expected invalid_request for {bad_id:?}"
            );
        }
    }

    #[test]
    fn enforces_path_security_readonly_missing_and_fail_closed_corrupt_or_future_stores() {
        let dir = tempdir().expect("tempdir");
        let (_, host_b64, host_id) = host_key_and_id(41);

        // Missing remote/ does not create any directory or file.
        assert_eq!(list(dir.path()), Ok(Vec::new()));
        assert_eq!(
            saved_config(dir.path(), &host_id, test_identity(5)).unwrap_err(),
            NOT_FOUND
        );
        assert!(!dir.path().join("remote").exists());

        // Untrusted profile paths fail with operation_restricted.
        assert_eq!(
            list(Path::new("relative-profile")),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            list(&dir.path().join("does-not-exist")),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            saved_config(Path::new("relative-profile"), &host_id, test_identity(5)).unwrap_err(),
            OPERATION_RESTRICTED
        );
        if cfg!(windows) {
            assert_eq!(
                list(Path::new(r"\\server\share\profile")),
                Err(OPERATION_RESTRICTED)
            );
        }

        // Future schema version and corrupt JSON fail closed without touching bytes on disk.
        let future_bytes = br#"{"version":2,"hosts":[]}"#;
        let remote_dir = dir.path().join("remote");
        fs::create_dir_all(&remote_dir).expect("create remote dir");
        let hosts_path = remote_dir.join("hosts.json");
        fs::write(&hosts_path, future_bytes).expect("write v2");
        assert_eq!(list(dir.path()), Err(UNSUPPORTED_VERSION));
        assert_eq!(
            saved_config(dir.path(), &host_id, test_identity(5)).unwrap_err(),
            UNSUPPORTED_VERSION
        );
        assert_eq!(fs::read(&hosts_path).expect("read v2"), future_bytes);

        let corrupt_bytes = b"{not-json";
        fs::write(&hosts_path, corrupt_bytes).expect("write corrupt");
        assert_eq!(list(dir.path()), Err(REQUEST_FAILED));
        assert_eq!(fs::read(&hosts_path).expect("read corrupt"), corrupt_bytes);

        // Duplicate IDs, all-zero keys, >100 hosts, and option-injecting targets fail closed.
        let zero_b64 = STANDARD.encode([0u8; KEY_LEN]);
        let zero_id = derive_host_id(&[0u8; KEY_LEN]);
        for bad_doc in [
            json!({
                "version": 1,
                "hosts": [
                    { "id": host_id, "publicKey": host_b64, "ssh": { "target": "box", "port": 41000 } },
                    { "id": host_id, "publicKey": host_b64, "ssh": { "target": "box", "port": 41001 } }
                ]
            }),
            json!({
                "version": 1,
                "hosts": [
                    { "id": zero_id, "publicKey": zero_b64, "ssh": { "target": "box", "port": 41000 } }
                ]
            }),
            json!({
                "version": 1,
                "hosts": [
                    { "id": host_id, "publicKey": host_b64, "ssh": { "target": "-oProxyCommand=x", "port": 41000 } }
                ]
            }),
            json!({
                "version": 1,
                "hosts": vec![json!({ "id": host_id, "publicKey": host_b64 }); MAX_STORED_HOSTS + 1]
            }),
        ] {
            write_hosts_json(dir.path(), &bad_doc);
            assert_eq!(list(dir.path()), Err(REQUEST_FAILED));
        }

        // Unsafe identityFile paths are rejected preflight without reading any file.
        for (is_win, bad_key) in [
            (true, r"\\server\share\id_ed25519"),
            (true, r"C:\Users\alice\.ssh\id_ed25519:stream"),
            (true, r"C:\Users\alice\..\bob\id_ed25519"),
            (true, r"C:\Users\alice\.ssh\evil.cmd"),
            (false, "/home/alice/../bob/id_ed25519"),
            (false, "//server/share/id_ed25519"),
            (false, "/home/alice/.ssh/evil.sh"),
        ] {
            write_hosts_json(
                dir.path(),
                &json!({
                    "version": 1,
                    "hosts": [
                        {
                            "id": host_id,
                            "publicKey": host_b64,
                            "removed": false,
                            "ssh": {
                                "target": "alice@dev",
                                "port": 41000,
                                "identityFile": bad_key
                            }
                        }
                    ]
                }),
            );
            assert_eq!(list_with_env(dir.path(), is_win), Ok(Vec::new()));
            assert_eq!(
                saved_config_with_env(dir.path(), &host_id, test_identity(5), is_win, None)
                    .unwrap_err(),
                OPERATION_RESTRICTED,
                "expected operation_restricted for identityFile {bad_key:?}"
            );
        }

        // Hardlinked hosts.json, hosts.json.tmp, and ssh-known-hosts are rejected.
        write_hosts_json(
            dir.path(),
            &json!({
                "version": 1,
                "hosts": [
                    { "id": host_id, "publicKey": host_b64, "removed": false, "ssh": { "target": "dev", "port": 41000 } }
                ]
            }),
        );
        let outside = dir.path().join("outside-link.json");
        fs::hard_link(&hosts_path, &outside).expect("hard link hosts.json");
        assert_eq!(list(dir.path()), Err(OPERATION_RESTRICTED));
        assert_eq!(
            saved_config(dir.path(), &host_id, test_identity(5)).unwrap_err(),
            OPERATION_RESTRICTED
        );
        fs::remove_file(&outside).expect("remove hard link");

        let tmp_path = remote_dir.join("hosts.json.tmp");
        fs::write(&tmp_path, b"{}").expect("write hosts.json.tmp");
        let tmp_link = dir.path().join("outside-tmp.json");
        fs::hard_link(&tmp_path, &tmp_link).expect("hard link hosts.json.tmp");
        assert_eq!(list(dir.path()), Err(OPERATION_RESTRICTED));
        fs::remove_file(&tmp_link).expect("remove tmp hard link");
        fs::remove_file(&tmp_path).expect("remove tmp file");

        let kh_path = ssh_known_hosts_file(dir.path());
        fs::write(&kh_path, "").expect("write ssh-known-hosts");
        let kh_link = dir.path().join("outside-kh");
        fs::hard_link(&kh_path, &kh_link).expect("hard link ssh-known-hosts");
        assert_eq!(list(dir.path()), Err(OPERATION_RESTRICTED));
        assert_eq!(
            saved_config(dir.path(), &host_id, test_identity(5)).unwrap_err(),
            OPERATION_RESTRICTED
        );
        fs::remove_file(&kh_link).expect("remove kh link");
        assert_eq!(list(dir.path()), Ok(vec![host_id]));
    }

    #[test]
    fn directory_returns_mixed_ssh_and_wsl_in_stored_order_without_disk_mutation() {
        let dir = tempdir().expect("tempdir");

        // Missing remote/ returns empty without creating files or directories.
        assert_eq!(directory(dir.path()), Ok(Vec::new()));
        assert!(!dir.path().join("remote").exists());

        let (_, ssh_b64, ssh_id) = host_key_and_id(51);
        let (_, wsl_b64, wsl_id) = host_key_and_id(52);
        let (_, ssh2_b64, ssh2_id) = host_key_and_id(53);
        let key_path = sample_identity_file(true);

        write_hosts_json(
            dir.path(),
            &json!({
                "version": 1,
                "hosts": [
                    {
                        "id": wsl_id,
                        "publicKey": wsl_b64,
                        "name": "Ubuntu",
                        "platform": "linux",
                        "version": "0.1.10",
                        "addresses": [],
                        "deviceName": "DeskPC",
                        "addedAt": 1_700_000_000_000u64,
                        "lastOnlineAt": null,
                        "removed": false,
                        "account": null,
                        "wsl": {
                            "distro": "Ubuntu-24.04",
                            "port": 49123,
                            "startup": "on_demand",
                            "managedRun": true
                        }
                    },
                    {
                        "id": ssh_id,
                        "publicKey": ssh_b64,
                        "name": "Build Server",
                        "systemName": "build.internal",
                        "platform": "linux",
                        "version": "0.1.11",
                        "addresses": [],
                        "deviceName": "Workstation",
                        "addedAt": 1_700_000_000_100u64,
                        "lastOnlineAt": 1_700_000_200_000u64,
                        "removed": false,
                        "ssh": {
                            "target": "alice@build-box",
                            "port": 47821,
                            "sshPort": 2222,
                            "identityFile": key_path,
                            "startup": "on_demand",
                            "idleTimeoutMinutes": 15
                        }
                    },
                    {
                        "id": ssh2_id,
                        "publicKey": ssh2_b64,
                        "name": "GPU Box",
                        "platform": "linux",
                        "version": "0.1.12",
                        "addresses": [],
                        "removed": false,
                        "ssh": {
                            "target": "gpu-box",
                            "port": 47822
                        }
                    }
                ]
            }),
        );

        let before = fs::read(dir.path().join("remote").join("hosts.json")).expect("read before");
        let rows = directory_with_env(dir.path(), true).expect("windows mixed directory");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, wsl_id);
        assert!(!rows[0].is_ssh);
        assert_eq!(rows[1].id, ssh_id);
        assert!(rows[1].is_ssh);
        assert_eq!(rows[2].id, ssh2_id);
        assert!(rows[2].is_ssh);

        // SavedRow Debug must never leak local key file paths or base64 keys.
        let debug = format!("{rows:?}");
        assert!(!debug.contains(key_path));
        assert!(!debug.contains(&ssh_b64));
        assert!(!debug.contains(&wsl_b64));

        // Non-Windows refuses the whole set when a WSL host is present (never skips).
        assert_eq!(
            directory_with_env(dir.path(), false),
            Err(UNSUPPORTED_PLATFORM)
        );
        // Existing pairings require an existing identity key (never synthesize a replacement).
        assert_eq!(connections(dir.path(), None).err(), Some(HOST_START_FAILED));

        // Disk bytes and directory contents remain untouched (no device-key creation).
        assert_eq!(
            fs::read(dir.path().join("remote").join("hosts.json")).expect("read after"),
            before
        );
        assert!(!dir.path().join("remote").join("device-key.json").exists());
    }

    #[test]
    fn directory_fails_preflight_on_any_unsupported_removed_stale_or_unknown_entry() {
        let dir = tempdir().expect("tempdir");
        let (_, ok_b64, ok_id) = host_key_and_id(61);
        let (_, other_b64, other_id) = host_key_and_id(62);
        let (_, tampered_b64, _) = host_key_and_id(63);

        let valid_ssh = json!({
            "id": ok_id,
            "publicKey": ok_b64,
            "name": "OK SSH",
            "platform": "linux",
            "version": "0.1.10",
            "addresses": [],
            "removed": false,
            "ssh": { "target": "alice@ok-box", "port": 47001 }
        });

        let cases: &[(&str, &str, Value)] = &[
            (
                "direct_lan_host",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "addresses": [{ "host": "192.168.1.50", "port": 47002 }],
                            "removed": false
                        }
                    ]
                }),
            ),
            (
                "ssh_with_nonempty_addresses",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "addresses": [{ "host": "192.168.1.50", "port": 47002 }],
                            "removed": false,
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "relay_bound_host",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "relay": { "id": "relay-1", "relays": [] },
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "relay_route_override",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "relayRoute": "prefer:official",
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "unsupported_provider_field",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "provider": "tailscale",
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "dual_ssh_and_wsl",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "ssh": { "target": "box", "port": 47002 },
                            "wsl": { "distro": "Ubuntu", "port": 47002, "startup": "on_launch" }
                        }
                    ]
                }),
            ),
            (
                "unsupported_ssh_login_extension",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "ssh": { "target": "box", "port": 47002, "password": "secret" }
                        }
                    ]
                }),
            ),
            (
                "legacy_unparseable_ssh_target",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "ssh": { "target": "ssh://alice@box/path", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "unsafe_identity_file",
                OPERATION_RESTRICTED,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "ssh": {
                                "target": "alice@box",
                                "port": 47002,
                                "identityFile": r"\\server\share\id_ed25519"
                            }
                        }
                    ]
                }),
            ),
            (
                "removed_record_requiring_projection",
                OPERATION_RESTRICTED,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": true,
                            "ssh": { "target": "old-box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "stale_account_binding",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "account": "acct_123",
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "stale_other_account_binding",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "otherAccount": "acct_456",
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "stale_client_id_binding",
                UNSUPPORTED_OP,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "clientId": "cli_789",
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "unknown_host_feature_field",
                UNSUPPORTED_VERSION,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "features": ["future-tunnel"],
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "unknown_host_login_field",
                UNSUPPORTED_VERSION,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "login": { "kind": "interactive" },
                            "ssh": { "target": "box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "unknown_root_feature_field",
                UNSUPPORTED_VERSION,
                json!({
                    "version": 1,
                    "features": ["v2-sync"],
                    "hosts": [&valid_ssh]
                }),
            ),
            (
                "mismatched_id_and_public_key",
                OPERATION_RESTRICTED,
                json!({
                    "version": 1,
                    "hosts": [
                        &valid_ssh,
                        {
                            "id": other_id,
                            "publicKey": tampered_b64,
                            "removed": false,
                            "ssh": { "target": "spoof-box", "port": 47002 }
                        }
                    ]
                }),
            ),
            (
                "sensitive_marker_in_ssh_target",
                OPERATION_RESTRICTED,
                json!({
                    "version": 1,
                    "hosts": [
                        {
                            "id": other_id,
                            "publicKey": other_b64,
                            "removed": false,
                            "ssh": { "target": "https://kettu.sh/pair#secret", "port": 47002 }
                        }
                    ]
                }),
            ),
        ];

        for (label, expected_err, doc) in cases {
            write_hosts_json(dir.path(), doc);
            assert_eq!(
                directory_with_env(dir.path(), true),
                Err(*expected_err),
                "expected {expected_err} for {label}"
            );
        }

        // Untrusted profile and hardlinked ssh-known-hosts fail with operation_restricted.
        assert_eq!(
            directory(Path::new("relative-profile")),
            Err(OPERATION_RESTRICTED)
        );
        write_hosts_json(dir.path(), &json!({ "version": 1, "hosts": [&valid_ssh] }));
        let kh_path = ssh_known_hosts_file(dir.path());
        fs::write(&kh_path, "").expect("write ssh-known-hosts");
        let kh_link = dir.path().join("outside-kh-dir");
        fs::hard_link(&kh_path, &kh_link).expect("hard link ssh-known-hosts");
        assert_eq!(directory(dir.path()), Err(OPERATION_RESTRICTED));
        fs::remove_file(&kh_link).expect("remove kh link");
        let rows = directory(dir.path()).expect("valid directory after cleanup");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, ok_id);
        assert!(rows[0].is_ssh);

        // Integrates directly with saved_config + SshHostHub::new snapshot with zero side effects.
        let cfg = saved_config(dir.path(), &rows[0].id, test_identity(9)).expect("saved config");
        let hub = SshHostHub::new(cfg).expect("hub preflight");
        let wire = rows[0]
            .project(&hub.snapshot())
            .expect("project cold hub snapshot");
        assert_eq!(wire["id"], json!(ok_id));
        assert_eq!(wire["name"], json!("OK SSH"));
        assert_eq!(wire["state"], json!("offline"));
        assert_eq!(wire["online"], json!(false));
        assert_eq!(wire["isSsh"], json!(true));
        assert_eq!(wire["sshTarget"], json!("alice@ok-box"));
        assert_eq!(wire["sshStartup"], json!("on_launch"));
        assert_eq!(wire["sshIdleTimeoutMinutes"], json!(0));
        assert!(wire.get("generation").is_none());
        assert!(wire.get("link").is_none());
    }
}
