//! Wire host projection for validated saved SSH and WSL remote hosts.
//!
//! Mirrors `native/desktop/preview/live-hosts.ts` (`projectHostRow`, `collectHosts`),
//! `native/desktop/preview/live-ssh-hosts.ts` (`projectSshHost`),
//! `native/desktop/preview/live-host-wsl.ts` (`projectWslRoute`),
//! `native/desktop/preview/live-hosts-topology.ts` (`projectHostLink`), and
//! `native/desktop/src/hosts_live.rs` (`HostItem`).

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::super::channel::{LoopbackHost, TransportKind};
use super::super::hub::{HubSnapshot, HubState, SanitizedError};
use super::super::vault::{sanitize_ssh_raw_error, utf16_len};
use super::{
    INVALID_REQUEST, MAX_SAFE_INTEGER, OPERATION_RESTRICTED, SavedHostRecord, SavedSshRoute,
    SavedTransport, SavedWslRoute, StartupMode, UNSUPPORTED_OP,
};

const MAX_LABEL_CHARS: usize = 128;
const MAX_PLATFORM_CHARS: usize = 32;
const MAX_VERSION_CHARS: usize = 64;
const MAX_WSL_DISTRO_CHARS: usize = 255;
const MAX_SSH_FAILURE_DETAIL_CHARS: usize = 120;
const DEFAULT_SSH_ON_DEMAND_IDLE_MINUTES: u16 = 10;
const PAIRING_LINK_PREFIX: &str = "https://kettu.sh/pair#";

#[derive(Clone, Debug, PartialEq, Eq)]
enum SavedRowRoute {
    Ssh {
        target: String,
        daemon_port: u16,
        server_id: Option<String>,
        ssh_port: Option<u16>,
        has_identity_file: bool,
        startup: StartupMode,
        idle_timeout_minutes: Option<u16>,
    },
    Wsl {
        distro: String,
        startup: StartupMode,
        managed_run: bool,
    },
}

/// Validated saved SSH or WSL host record ready to project into desktop wire host JSON.
///
/// Intentionally stores neither private/public keys nor local identity file paths so `Debug`
/// and wire projections never expose key material or filesystem paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedRow {
    pub id: String,
    pub is_ssh: bool,
    name: Option<String>,
    system_name: Option<String>,
    display_name: Option<String>,
    platform: Option<String>,
    version: Option<String>,
    device_name: Option<String>,
    added_at: Option<i64>,
    last_online_at: Option<i64>,
    route: SavedRowRoute,
}

impl SavedRow {
    pub(super) fn from_record(record: SavedHostRecord) -> Result<Self, &'static str> {
        let (is_ssh, route) = match record.transport {
            SavedTransport::Ssh(SavedSshRoute {
                target,
                port,
                server_id,
                ssh_port,
                identity_file,
                startup,
                idle_timeout_minutes,
                ..
            }) => {
                let sanitized_target =
                    sanitize_text(&target, MAX_LABEL_CHARS).ok_or(OPERATION_RESTRICTED)?;
                (
                    true,
                    SavedRowRoute::Ssh {
                        target: sanitized_target,
                        daemon_port: port,
                        server_id,
                        ssh_port,
                        has_identity_file: identity_file.is_some(),
                        startup,
                        idle_timeout_minutes,
                    },
                )
            }
            SavedTransport::Wsl(SavedWslRoute {
                distro,
                startup,
                managed_run,
                ..
            }) => {
                let sanitized_distro =
                    sanitize_text(&distro, MAX_WSL_DISTRO_CHARS).ok_or(OPERATION_RESTRICTED)?;
                (
                    false,
                    SavedRowRoute::Wsl {
                        distro: sanitized_distro,
                        startup,
                        managed_run,
                    },
                )
            }
            SavedTransport::UnsupportedProvider => return Err(UNSUPPORTED_OP),
        };
        Ok(Self {
            id: record.id,
            is_ssh,
            name: record.name,
            system_name: record.system_name,
            display_name: record.display_name,
            platform: record.platform,
            version: record.version,
            device_name: record.device_name,
            added_at: record.added_at,
            last_online_at: record.last_online_at,
            route,
        })
    }

    /// Projects this saved host and its live [`HubSnapshot`] into the desktop wire host object
    /// (`WireHost` in `live-hosts.ts` / `HostItem` in `hosts_live.rs`).
    pub fn project(&self, snapshot: &HubSnapshot) -> Result<Value, &'static str> {
        if snapshot.host_id.as_deref() != Some(self.id.as_str()) {
            return Err(INVALID_REQUEST);
        }
        if self.is_ssh != matches!(snapshot.transport, TransportKind::Ssh) {
            return Err(INVALID_REQUEST);
        }
        if snapshot.state == HubState::Online
            && !(1..=MAX_SAFE_INTEGER as u64).contains(&snapshot.generation)
        {
            return Err(INVALID_REQUEST);
        }

        let welcome = snapshot.welcome.as_ref();
        let boot_host = snapshot
            .bootstrap
            .as_ref()
            .and_then(|boot| boot.host.as_ref());

        let host_name = welcome
            .map(|w| w.host.name.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| boot_host.map(|h| h.name.as_str()).filter(|s| !s.is_empty()))
            .or(self.name.as_deref());

        let effective_display = match (welcome, self.display_name.as_deref()) {
            (Some(w), Some(alias))
                if self.name.as_deref().is_some_and(|prev| w.host.name != prev)
                    || w.host.name == alias =>
            {
                None
            }
            (_, alias) => alias,
        };

        let name = effective_display
            .and_then(|s| sanitize_text(s, MAX_LABEL_CHARS))
            .or_else(|| host_name.and_then(|s| sanitize_text(s, MAX_LABEL_CHARS)))
            .unwrap_or_else(|| self.id.clone());

        let raw_system = welcome
            .and_then(|w| w.host.system_name.as_deref())
            .or(self.system_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| sanitize_text(s, MAX_LABEL_CHARS))
            .filter(|s| s != &name)
            .or_else(|| {
                effective_display?;
                host_name
                    .and_then(|s| sanitize_text(s, MAX_LABEL_CHARS))
                    .filter(|s| s != &name)
            });

        let platform = welcome
            .map(|w| w.host.platform.as_str())
            .and_then(|s| sanitize_text(s, MAX_PLATFORM_CHARS))
            .or_else(|| {
                boot_host
                    .map(|h| h.platform.as_str())
                    .and_then(|s| sanitize_text(s, MAX_PLATFORM_CHARS))
            })
            .or_else(|| {
                self.platform
                    .as_deref()
                    .and_then(|s| sanitize_text(s, MAX_PLATFORM_CHARS))
            })
            .unwrap_or_else(|| "unknown".to_owned());

        let version = welcome
            .map(|w| w.host.version.as_str())
            .and_then(|s| sanitize_text(s, MAX_VERSION_CHARS))
            .or_else(|| {
                boot_host
                    .map(|h| h.version.as_str())
                    .and_then(|s| sanitize_text(s, MAX_VERSION_CHARS))
            })
            .or_else(|| {
                self.version
                    .as_deref()
                    .and_then(|s| sanitize_text(s, MAX_VERSION_CHARS))
            })
            .unwrap_or_default();

        let device_name = welcome
            .map(|w| w.device.name.as_str())
            .and_then(|s| sanitize_text(s, MAX_LABEL_CHARS))
            .or_else(|| {
                self.device_name
                    .as_deref()
                    .and_then(|s| sanitize_text(s, MAX_LABEL_CHARS))
            });

        let status = self.project_status(snapshot);

        let via = match (&self.route, status.online) {
            (SavedRowRoute::Ssh { .. }, _) => "ssh",
            (SavedRowRoute::Wsl { .. }, true) => "direct",
            (SavedRowRoute::Wsl { .. }, false) => "wsl",
        };

        let mut obj = Map::new();
        obj.insert("id".to_owned(), Value::String(self.id.clone()));
        obj.insert("name".to_owned(), Value::String(name));
        if let Some(system_name) = raw_system {
            obj.insert("systemName".to_owned(), Value::String(system_name));
        }
        obj.insert("platform".to_owned(), Value::String(platform));
        obj.insert("online".to_owned(), Value::Bool(status.online));
        if status.standby {
            obj.insert("standby".to_owned(), Value::Bool(true));
        }
        obj.insert("state".to_owned(), Value::String(status.state.to_owned()));
        if status.disconnected {
            obj.insert("disconnected".to_owned(), Value::Bool(true));
        }
        if let Some(stop_reason) = status.stop_reason {
            obj.insert(
                "stopReason".to_owned(),
                Value::String(stop_reason.to_owned()),
            );
        }
        obj.insert("version".to_owned(), Value::String(version));
        obj.insert("via".to_owned(), Value::String(via.to_owned()));
        obj.insert("isSsh".to_owned(), Value::Bool(self.is_ssh));

        match &self.route {
            SavedRowRoute::Ssh {
                target,
                server_id,
                daemon_port: _,
                ssh_port,
                has_identity_file,
                startup,
                idle_timeout_minutes,
            } => {
                if *has_identity_file {
                    obj.insert("sshHasIdentityFile".to_owned(), Value::Bool(true));
                }
                obj.insert(
                    "sshStartup".to_owned(),
                    Value::String(startup.as_wire().to_owned()),
                );
                obj.insert(
                    "sshIdleTimeoutMinutes".to_owned(),
                    json!(effective_ssh_idle_timeout(*startup, *idle_timeout_minutes)),
                );
                if let Some(paused) = status.ssh_paused {
                    obj.insert("sshPaused".to_owned(), Value::String(paused.to_owned()));
                }
                if status.retrying {
                    obj.insert("retrying".to_owned(), Value::Bool(true));
                }
                if let Some(failure) = status.ssh_failure {
                    obj.insert("sshFailure".to_owned(), failure);
                }
                obj.insert("sshTarget".to_owned(), Value::String(target.clone()));
                if let Some(id) = server_id {
                    obj.insert("sshServerId".to_owned(), Value::String(id.clone()));
                }
                if let Some(port) = ssh_port {
                    obj.insert("sshPort".to_owned(), json!(*port));
                }
            }
            SavedRowRoute::Wsl {
                distro,
                startup,
                managed_run,
            } => {
                let mut wsl = Map::new();
                wsl.insert("distro".to_owned(), Value::String(distro.clone()));
                wsl.insert(
                    "startup".to_owned(),
                    Value::String(startup.as_wire().to_owned()),
                );
                if *managed_run {
                    wsl.insert("managedRun".to_owned(), Value::Bool(true));
                }
                obj.insert("wsl".to_owned(), Value::Object(wsl));
                if let Some(paused) = status.wsl_paused {
                    obj.insert("wslPaused".to_owned(), Value::String(paused.to_owned()));
                }
            }
        }

        obj.insert(
            "lastOnlineAt".to_owned(),
            self.last_online_at.map_or(Value::Null, |ts| json!(ts)),
        );
        if let Some(added_at) = self.added_at {
            obj.insert("addedAt".to_owned(), json!(added_at));
        }
        if let Some(dev_name) = device_name {
            obj.insert("deviceName".to_owned(), Value::String(dev_name));
        }
        if status.online {
            if let Some(link) = self.project_link(snapshot) {
                obj.insert("link".to_owned(), link);
            }
            obj.insert("generation".to_owned(), json!(snapshot.generation));
        }

        Ok(Value::Object(obj))
    }

    pub fn starts_on_launch(&self) -> bool {
        self.startup_mode() == StartupMode::OnLaunch
    }

    fn startup_mode(&self) -> StartupMode {
        match &self.route {
            SavedRowRoute::Ssh { startup, .. } | SavedRowRoute::Wsl { startup, .. } => *startup,
        }
    }

    fn project_status(&self, snapshot: &HubSnapshot) -> ProjectedStatus {
        let startup = self.startup_mode();
        let err = snapshot.last_error.as_ref();
        let stop_reason = stop_reason_from_error(err);
        let active_err = err.filter(|e| e.code != "cancelled");

        match snapshot.state {
            HubState::Online => ProjectedStatus {
                state: "online",
                online: true,
                ..ProjectedStatus::default()
            },
            HubState::Connecting => ProjectedStatus {
                state: "connecting",
                ..ProjectedStatus::default()
            },
            HubState::Idle => {
                if let Some(reason) = stop_reason {
                    return ProjectedStatus {
                        state: "stopped",
                        stop_reason: Some(reason),
                        ..ProjectedStatus::default()
                    };
                }
                if let Some(failure_err) = active_err {
                    return ProjectedStatus {
                        state: "offline",
                        ssh_failure: self.is_ssh.then(|| project_ssh_failure(failure_err)),
                        ..ProjectedStatus::default()
                    };
                }
                let paused = startup != StartupMode::OnLaunch;
                let standby = startup == StartupMode::OnDemand;
                ProjectedStatus {
                    state: "offline",
                    standby,
                    ssh_paused: (self.is_ssh && paused).then_some("idle"),
                    wsl_paused: (!self.is_ssh && paused).then_some("idle"),
                    ..ProjectedStatus::default()
                }
            }
            HubState::Reconnecting => {
                if let Some(reason) = stop_reason {
                    return ProjectedStatus {
                        state: "stopped",
                        stop_reason: Some(reason),
                        ..ProjectedStatus::default()
                    };
                }
                ProjectedStatus {
                    state: "offline",
                    retrying: self.is_ssh,
                    ssh_failure: if self.is_ssh {
                        active_err.map(project_ssh_failure)
                    } else {
                        None
                    },
                    ..ProjectedStatus::default()
                }
            }
            HubState::Disconnected => {
                if let Some(reason) = stop_reason {
                    return ProjectedStatus {
                        state: "stopped",
                        stop_reason: Some(reason),
                        ..ProjectedStatus::default()
                    };
                }
                if let Some(failure_err) = active_err {
                    ProjectedStatus {
                        state: "offline",
                        ssh_failure: self.is_ssh.then(|| project_ssh_failure(failure_err)),
                        ..ProjectedStatus::default()
                    }
                } else {
                    ProjectedStatus {
                        state: "offline",
                        disconnected: true,
                        wsl_paused: (!self.is_ssh).then_some("disconnected"),
                        ..ProjectedStatus::default()
                    }
                }
            }
            HubState::Stopped => {
                if let Some(reason) = stop_reason {
                    ProjectedStatus {
                        state: "stopped",
                        stop_reason: Some(reason),
                        ..ProjectedStatus::default()
                    }
                } else if self.is_ssh
                    && active_err
                        .is_some_and(|e| matches!(e.code, "other_host" | "ssh_host_changed"))
                {
                    ProjectedStatus {
                        state: "offline",
                        ssh_failure: Some(json!({ "problem": "host_changed" })),
                        ..ProjectedStatus::default()
                    }
                } else {
                    ProjectedStatus {
                        state: "stopped",
                        ..ProjectedStatus::default()
                    }
                }
            }
            HubState::Closed => {
                if let Some(reason) = stop_reason {
                    ProjectedStatus {
                        state: "stopped",
                        stop_reason: Some(reason),
                        ..ProjectedStatus::default()
                    }
                } else if let Some(failure_err) = active_err {
                    ProjectedStatus {
                        state: "offline",
                        ssh_failure: self.is_ssh.then(|| project_ssh_failure(failure_err)),
                        ..ProjectedStatus::default()
                    }
                } else {
                    ProjectedStatus {
                        state: "offline",
                        disconnected: true,
                        wsl_paused: (!self.is_ssh).then_some("disconnected"),
                        ..ProjectedStatus::default()
                    }
                }
            }
        }
    }

    fn project_link(&self, snapshot: &HubSnapshot) -> Option<Value> {
        if self.is_ssh {
            return Some(json!({
                "via": "ssh",
                "path": "ssh",
                "rtt": Value::Null,
                "rttScope": "end",
            }));
        }
        let loopback = snapshot.loopback?;
        let address = match loopback.host {
            LoopbackHost::Ipv4 => "127.0.0.1",
            LoopbackHost::Ipv6 => "::1",
        };
        Some(json!({
            "via": "lan-direct",
            "path": "direct",
            "rtt": Value::Null,
            "rttScope": "end",
            "address": address,
        }))
    }
}

#[derive(Default)]
struct ProjectedStatus {
    state: &'static str,
    online: bool,
    standby: bool,
    disconnected: bool,
    stop_reason: Option<&'static str>,
    ssh_paused: Option<&'static str>,
    wsl_paused: Option<&'static str>,
    retrying: bool,
    ssh_failure: Option<Value>,
}

const fn effective_ssh_idle_timeout(startup: StartupMode, stored: Option<u16>) -> u16 {
    match startup {
        StartupMode::OnLaunch => 0,
        StartupMode::OnDemand => match stored {
            Some(minutes) => minutes,
            None => DEFAULT_SSH_ON_DEMAND_IDLE_MINUTES,
        },
        StartupMode::Manual => match stored {
            Some(minutes) => minutes,
            None => 0,
        },
    }
}

fn stop_reason_from_error(err: Option<&SanitizedError>) -> Option<&'static str> {
    let err = err?;
    match err.code {
        "update_client" => Some("update_client"),
        "update_host" => Some("update_host"),
        "other_account" => Some("other_account"),
        "removed" => Some("removed"),
        "operation_restricted" if err.detail == "removed" => Some("removed"),
        _ => None,
    }
}

fn ssh_failure_problem(code: &str) -> &'static str {
    match code {
        "ssh_missing" => "missing",
        "ssh_unreachable" | "timeout" => "unreachable",
        "ssh_auth" | "auth_failed" => "auth",
        "ssh_host_unknown" => "host_unknown",
        "ssh_host_changed" | "other_host" => "host_changed",
        "ssh_forwarding" => "forwarding",
        "ssh_not_running" | "ssh_not_installed" | "ssh_refused" => "refused",
        _ => "failed",
    }
}

fn project_ssh_failure(err: &SanitizedError) -> Value {
    let problem = ssh_failure_problem(err.code);
    let mut obj = Map::new();
    obj.insert("problem".to_owned(), Value::String(problem.to_owned()));
    if problem == "failed" {
        let sanitized = sanitize_ssh_raw_error(&err.detail);
        if let Some(line) = sanitized
            .split('\n')
            .map(str::trim)
            .find(|line| !line.is_empty())
            && !has_sensitive_marker(line)
        {
            let detail = truncate_utf16(line, MAX_SSH_FAILURE_DETAIL_CHARS);
            if !detail.is_empty() {
                obj.insert("detail".to_owned(), Value::String(detail));
            }
        }
    }
    Value::Object(obj)
}

fn has_sensitive_marker(value: &str) -> bool {
    static SENSITIVE_RE: OnceLock<Regex> = OnceLock::new();
    if value.to_ascii_lowercase().contains(PAIRING_LINK_PREFIX) {
        return true;
    }
    SENSITIVE_RE
        .get_or_init(|| {
            Regex::new(r"(?i)-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-")
                .expect("valid sensitive marker regex")
        })
        .is_match(value)
}

fn sanitize_text(raw: &str, max_utf16: usize) -> Option<String> {
    let mut collapsed = String::with_capacity(raw.len().min(max_utf16 * 2));
    let mut in_ws = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    let cleaned = collapsed.trim_end();
    if cleaned.is_empty() || has_sensitive_marker(cleaned) {
        return None;
    }
    let out = truncate_utf16(cleaned, max_utf16);
    (!out.is_empty()).then_some(out)
}

fn truncate_utf16(s: &str, max_units: usize) -> String {
    if utf16_len(s) <= max_units {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::desktop::ssh::channel::{DaemonBootstrap, DaemonHostInfo, LoopbackTarget};
    use crate::desktop::ssh::hub::HubError;
    use crate::transport::session::{ClosingReason, Welcome, WelcomeDevice, WelcomeHost};

    const SSH_ID: &str = "0123456789abcdef0123456789abcdef";
    const WSL_ID: &str = "fedcba9876543210fedcba9876543210";

    fn sample_ssh_row(startup: StartupMode, idle_timeout_minutes: Option<u16>) -> SavedRow {
        SavedRow {
            id: SSH_ID.to_owned(),
            is_ssh: true,
            name: Some("build-box".to_owned()),
            system_name: Some("build-box.lan".to_owned()),
            display_name: Some("Build Box".to_owned()),
            platform: Some("linux".to_owned()),
            version: Some("0.1.9".to_owned()),
            device_name: Some("Workstation".to_owned()),
            added_at: Some(1_700_000_000_000),
            last_online_at: Some(1_700_000_100_000),
            route: SavedRowRoute::Ssh {
                target: "alice@build-box".to_owned(),
                daemon_port: 47821,
                server_id: None,
                ssh_port: Some(2222),
                has_identity_file: true,
                startup,
                idle_timeout_minutes,
            },
        }
    }

    fn sample_wsl_row(startup: StartupMode, managed_run: bool) -> SavedRow {
        SavedRow {
            id: WSL_ID.to_owned(),
            is_ssh: false,
            name: Some("Ubuntu".to_owned()),
            system_name: None,
            display_name: None,
            platform: Some("linux".to_owned()),
            version: Some("0.1.10".to_owned()),
            device_name: Some("DeskPC".to_owned()),
            added_at: Some(1_700_000_000_500),
            last_online_at: None,
            route: SavedRowRoute::Wsl {
                distro: "Ubuntu-24.04".to_owned(),
                startup,
                managed_run,
            },
        }
    }

    fn base_snapshot(id: &str, transport: TransportKind, state: HubState) -> HubSnapshot {
        HubSnapshot {
            state,
            generation: 0,
            host_id: Some(id.to_owned()),
            device_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            transport,
            loopback: Some(LoopbackTarget {
                host: LoopbackHost::Ipv4,
                port: 47821,
            }),
            welcome: None,
            bootstrap: None,
            terminal_allowed: false,
            supports_data_lane: false,
            last_error: None,
        }
    }

    fn sample_welcome(name: &str, system_name: Option<&str>) -> Welcome {
        Welcome {
            protocol: 2,
            host: WelcomeHost {
                name: name.to_owned(),
                platform: "linux".to_owned(),
                version: "0.2.0".to_owned(),
                system_name: system_name.map(str::to_owned),
                device_id: None,
            },
            features: vec!["data-lane".to_owned(), "load".to_owned()],
            role: "host".to_owned(),
            device: WelcomeDevice {
                id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                name: "LiveDesk".to_owned(),
            },
            terminal: true,
            addresses: Vec::new(),
            relay: None,
            resume: None,
            resumed: None,
            account: None,
            client_id: None,
            daemon: None,
        }
    }

    #[test]
    fn projects_online_ssh_host_with_generation_link_welcome_overrides_and_idle_policy() {
        let row = sample_ssh_row(StartupMode::OnLaunch, Some(15));
        let mut snap = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Online);
        snap.generation = 4;
        snap.welcome = Some(sample_welcome("Prod Server", Some("prod.internal")));
        snap.terminal_allowed = true;
        snap.supports_data_lane = true;

        let wire = row.project(&snap).expect("project online ssh host");
        assert_eq!(
            wire,
            json!({
                "id": SSH_ID,
                "name": "Prod Server",
                "systemName": "prod.internal",
                "platform": "linux",
                "online": true,
                "state": "online",
                "version": "0.2.0",
                "via": "ssh",
                "isSsh": true,
                "sshHasIdentityFile": true,
                "sshStartup": "on_launch",
                "sshIdleTimeoutMinutes": 0,
                "sshTarget": "alice@build-box",
                "sshPort": 2222,
                "lastOnlineAt": 1_700_000_100_000i64,
                "addedAt": 1_700_000_000_000i64,
                "deviceName": "LiveDesk",
                "link": {
                    "via": "ssh",
                    "path": "ssh",
                    "rtt": null,
                    "rttScope": "end"
                },
                "generation": 4
            })
        );
        assert!(wire.get("identityFile").is_none());
        assert!(wire.get("directAddresses").is_none());
        assert!(wire.get("routes").is_none());
    }

    #[test]
    fn projects_online_and_offline_wsl_host_link_via_and_startup_modes() {
        let on_demand = sample_wsl_row(StartupMode::OnDemand, true);

        // Online IPv4 loopback projects `via: "direct"` and `lan-direct` link.
        let mut online = base_snapshot(WSL_ID, TransportKind::Wsl, HubState::Online);
        online.generation = 2;
        online.welcome = Some(sample_welcome("Ubuntu", Some("ubuntu.local")));
        let wire_online = on_demand.project(&online).expect("project online wsl");
        assert_eq!(wire_online["online"], json!(true));
        assert_eq!(wire_online["state"], json!("online"));
        assert_eq!(wire_online["via"], json!("direct"));
        assert_eq!(wire_online["isSsh"], json!(false));
        assert_eq!(wire_online["generation"], json!(2));
        assert_eq!(
            wire_online["wsl"],
            json!({ "distro": "Ubuntu-24.04", "startup": "on_demand", "managedRun": true })
        );
        assert_eq!(
            wire_online["link"],
            json!({
                "via": "lan-direct",
                "path": "direct",
                "rtt": null,
                "rttScope": "end",
                "address": "127.0.0.1"
            })
        );
        assert!(wire_online.get("sshStartup").is_none());
        assert!(wire_online.get("sshIdleTimeoutMinutes").is_none());

        // IPv6 loopback projects `::1`, and missing loopback omits `link`.
        online.loopback = Some(LoopbackTarget {
            host: LoopbackHost::Ipv6,
            port: 49123,
        });
        assert_eq!(
            on_demand.project(&online).unwrap()["link"]["address"],
            json!("::1")
        );
        online.loopback = None;
        assert!(on_demand.project(&online).unwrap().get("link").is_none());

        // Idle on_demand projects standby + wslPaused="idle" and omits generation/link.
        let mut idle = base_snapshot(WSL_ID, TransportKind::Wsl, HubState::Idle);
        idle.generation = 9;
        let wire_idle = on_demand
            .project(&idle)
            .expect("project idle on_demand wsl");
        assert_eq!(wire_idle["state"], json!("offline"));
        assert_eq!(wire_idle["online"], json!(false));
        assert_eq!(wire_idle["standby"], json!(true));
        assert_eq!(wire_idle["wslPaused"], json!("idle"));
        assert_eq!(wire_idle["via"], json!("wsl"));
        assert!(wire_idle.get("generation").is_none());
        assert!(wire_idle.get("link").is_none());
        assert!(wire_idle.get("disconnected").is_none());

        // Idle manual projects wslPaused="idle" WITHOUT standby.
        let manual = sample_wsl_row(StartupMode::Manual, false);
        let wire_manual = manual.project(&idle).expect("project idle manual wsl");
        assert_eq!(wire_manual["wslPaused"], json!("idle"));
        assert!(wire_manual.get("standby").is_none());
        assert!(wire_manual["wsl"].get("managedRun").is_none());

        // Explicit disconnect projects both disconnected=true and wslPaused="disconnected".
        let disc = base_snapshot(WSL_ID, TransportKind::Wsl, HubState::Disconnected);
        let wire_disc = on_demand.project(&disc).expect("project disconnected wsl");
        assert_eq!(wire_disc["state"], json!("offline"));
        assert_eq!(wire_disc["disconnected"], json!(true));
        assert_eq!(wire_disc["wslPaused"], json!("disconnected"));
        assert!(wire_disc.get("standby").is_none());
    }

    #[test]
    fn projects_ssh_standby_retrying_disconnected_stopped_and_sanitized_failures() {
        let on_demand = sample_ssh_row(StartupMode::OnDemand, None);

        // Idle on_demand SSH defaults idle timeout to 10m and sets standby + sshPaused="idle".
        let idle = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Idle);
        let wire_idle = on_demand.project(&idle).expect("idle on_demand ssh");
        assert_eq!(wire_idle["state"], json!("offline"));
        assert_eq!(wire_idle["standby"], json!(true));
        assert_eq!(wire_idle["sshPaused"], json!("idle"));
        assert_eq!(wire_idle["sshStartup"], json!("on_demand"));
        assert_eq!(wire_idle["sshIdleTimeoutMinutes"], json!(10));
        assert_eq!(wire_idle["name"], json!("Build Box"));
        assert_eq!(wire_idle["systemName"], json!("build-box.lan"));

        // Manual SSH defaults idle timeout to 0 and sets sshPaused="idle" without standby.
        let manual = sample_ssh_row(StartupMode::Manual, None);
        let wire_manual = manual.project(&idle).expect("idle manual ssh");
        assert_eq!(wire_manual["sshIdleTimeoutMinutes"], json!(0));
        assert_eq!(wire_manual["sshPaused"], json!("idle"));
        assert!(wire_manual.get("standby").is_none());

        // On-launch Idle is offline without standby or sshPaused.
        let on_launch = sample_ssh_row(StartupMode::OnLaunch, None);
        let wire_launch_idle = on_launch.project(&idle).expect("idle on_launch ssh");
        assert_eq!(wire_launch_idle["state"], json!("offline"));
        assert!(wire_launch_idle.get("sshPaused").is_none());
        assert!(wire_launch_idle.get("standby").is_none());

        // Reconnecting sets retrying=true, strips stale generation, and sanitizes failures.
        let mut recon = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Reconnecting);
        recon.generation = 7;
        recon.last_error = Some(SanitizedError {
            code: "ssh_failed",
            detail: format!("\n  password=supersecret {}\nsecond line", "x".repeat(160)),
        });
        let wire_recon = on_launch.project(&recon).expect("reconnecting ssh");
        assert_eq!(wire_recon["state"], json!("offline"));
        assert_eq!(wire_recon["retrying"], json!(true));
        assert!(wire_recon.get("generation").is_none());
        assert!(wire_recon.get("link").is_none());
        let failure = &wire_recon["sshFailure"];
        assert_eq!(failure["problem"], json!("failed"));
        let detail = failure["detail"].as_str().expect("sanitized detail");
        assert!(!detail.contains("supersecret"));
        assert!(detail.contains("[REDACTED]"));
        assert!(!detail.contains('\n'));
        assert!(utf16_len(detail) <= MAX_SSH_FAILURE_DETAIL_CHARS);

        // Non-"failed" problems never emit raw detail.
        for (code, expected_problem) in [
            ("ssh_missing", "missing"),
            ("ssh_unreachable", "unreachable"),
            ("timeout", "unreachable"),
            ("ssh_auth", "auth"),
            ("auth_failed", "auth"),
            ("ssh_host_unknown", "host_unknown"),
            ("ssh_host_changed", "host_changed"),
            ("other_host", "host_changed"),
            ("ssh_forwarding", "forwarding"),
            ("ssh_not_running", "refused"),
        ] {
            recon.last_error = Some(SanitizedError {
                code,
                detail: "sensitive host stderr".to_owned(),
            });
            let w = on_launch.project(&recon).expect("mapped ssh failure");
            assert_eq!(w["sshFailure"], json!({ "problem": expected_problem }));
        }

        // Sensitive markers (pairing link / public key) in failed detail drop detail entirely.
        recon.last_error = Some(SanitizedError {
            code: "ssh_failed",
            detail: "bad link https://kettu.sh/pair#secret-token".to_owned(),
        });
        assert_eq!(
            on_launch.project(&recon).unwrap()["sshFailure"],
            json!({ "problem": "failed" })
        );

        // Explicit disconnect sets disconnected=true; failed disconnect surfaces sshFailure.
        let disc_clean = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Disconnected);
        let wire_disc_clean = on_demand.project(&disc_clean).expect("clean disconnect");
        assert_eq!(wire_disc_clean["disconnected"], json!(true));
        assert!(wire_disc_clean.get("standby").is_none());
        assert!(wire_disc_clean.get("sshFailure").is_none());

        let mut disc_fail = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Disconnected);
        disc_fail.last_error = Some(SanitizedError {
            code: "ssh_auth",
            detail: "Permission denied".to_owned(),
        });
        let wire_disc_fail = on_demand.project(&disc_fail).expect("failed disconnect");
        assert!(wire_disc_fail.get("disconnected").is_none());
        assert_eq!(wire_disc_fail["sshFailure"], json!({ "problem": "auth" }));

        // Stopped reasons from HubError::Closing map accurately (including Removed!).
        for (reason, expected) in [
            (ClosingReason::Removed, "removed"),
            (ClosingReason::UpdateClient, "update_client"),
            (ClosingReason::UpdateHost, "update_host"),
            (ClosingReason::OtherAccount, "other_account"),
        ] {
            let mut stopped = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Stopped);
            stopped.last_error = Some(HubError::Closing(reason).to_sanitized());
            let w = on_launch.project(&stopped).expect("stopped host");
            assert_eq!(w["state"], json!("stopped"));
            assert_eq!(w["stopReason"], json!(expected));
            assert_eq!(w["online"], json!(false));
        }

        // HostKeyMismatch while Stopped surfaces SSH host_changed failure instead of hiding it.
        let mut mismatch = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Stopped);
        mismatch.last_error = Some(HubError::HostKeyMismatch.to_sanitized());
        let wire_mismatch = on_launch.project(&mismatch).expect("host mismatch");
        assert_eq!(wire_mismatch["state"], json!("offline"));
        assert_eq!(
            wire_mismatch["sshFailure"],
            json!({ "problem": "host_changed" })
        );
    }

    #[test]
    fn rejects_mismatched_or_invalid_snapshots_and_redacts_sensitive_metadata() {
        let ssh_row = sample_ssh_row(StartupMode::OnLaunch, None);

        // Missing or wrong host_id.
        let mut wrong_id = base_snapshot(WSL_ID, TransportKind::Ssh, HubState::Idle);
        assert_eq!(ssh_row.project(&wrong_id), Err(INVALID_REQUEST));
        wrong_id.host_id = None;
        assert_eq!(ssh_row.project(&wrong_id), Err(INVALID_REQUEST));

        // Mismatched transport kind.
        let wrong_transport = base_snapshot(SSH_ID, TransportKind::Wsl, HubState::Idle);
        assert_eq!(ssh_row.project(&wrong_transport), Err(INVALID_REQUEST));

        // Online with generation 0 or above JS safe integer limit.
        let mut bad_gen = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Online);
        bad_gen.generation = 0;
        assert_eq!(ssh_row.project(&bad_gen), Err(INVALID_REQUEST));
        bad_gen.generation = (MAX_SAFE_INTEGER as u64) + 1;
        assert_eq!(ssh_row.project(&bad_gen), Err(INVALID_REQUEST));

        // Sensitive markers in welcome/saved metadata fall back safely and never leak.
        let mut leaky = SavedRow {
            id: SSH_ID.to_owned(),
            is_ssh: true,
            name: Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA".to_owned()),
            system_name: Some("https://kettu.sh/pair#secret".to_owned()),
            display_name: None,
            platform: Some("linux".to_owned()),
            version: Some("0.1.0".to_owned()),
            device_name: Some("-----BEGIN PRIVATE KEY-----".to_owned()),
            added_at: None,
            last_online_at: None,
            route: SavedRowRoute::Ssh {
                target: "dev-box".to_owned(),
                daemon_port: 47821,
                server_id: None,
                ssh_port: None,
                has_identity_file: false,
                startup: StartupMode::OnLaunch,
                idle_timeout_minutes: None,
            },
        };
        let mut snap = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Connecting);
        snap.bootstrap = Some(DaemonBootstrap {
            system: None,
            version: None,
            host: Some(DaemonHostInfo {
                host_id: SSH_ID.to_owned(),
                public_key: "A".repeat(44),
                name: "-----BEGIN RSA PRIVATE KEY-----".to_owned(),
                platform: "linux".to_owned(),
                version: "0.2.1".to_owned(),
                port: 47821,
                service: Some(true),
            }),
            service: Some(true),
            systemd: Some(true),
            failed_exit: None,
        });
        let wire = leaky.project(&snap).expect("sanitized fallback");
        assert_eq!(wire["name"], json!(SSH_ID));
        assert_eq!(wire["version"], json!("0.2.1"));
        assert!(wire.get("systemName").is_none());
        assert!(wire.get("deviceName").is_none());

        // Clear display_name alias when host renames itself in Welcome; preserve when unchanged.
        leaky.name = Some("old-name".to_owned());
        leaky.display_name = Some("My Alias".to_owned());
        let mut online = base_snapshot(SSH_ID, TransportKind::Ssh, HubState::Online);
        online.generation = 1;
        online.welcome = Some(sample_welcome("old-name", None));
        let kept_alias = leaky.project(&online).expect("alias preserved");
        assert_eq!(kept_alias["name"], json!("My Alias"));
        assert_eq!(kept_alias["systemName"], json!("old-name"));

        online.welcome = Some(sample_welcome("new-name", None));
        let cleared_alias = leaky.project(&online).expect("alias cleared on rename");
        assert_eq!(cleared_alias["name"], json!("new-name"));
        assert!(cleared_alias.get("systemName").is_none());
    }
}
