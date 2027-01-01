//! Cold remote listener planning, validated `DirectStatus`
//! projection from actual bound socket addresses, and `listenChoices` matching
//! `live-hosting.ts`, `src/remote-host/direct.ts`, `src/remote-host/addresses.ts`,
//! and `src/shared/remote/listen.ts`.
//!
//! The broker persists a generated port only after binding succeeds.

mod server;
pub mod web;
mod wire;
pub(super) use server::Host;
pub use server::{Server, WebResponder};

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;

use serde_json::{Value, json};

use super::fs_safe::{
    HOST_START_FAILED, JsonRead, MAX_SMALL_JSON_BYTES, OPERATION_RESTRICTED, check_hosting_paths,
    check_profile_path, read_json_file, validate_profile_root,
};
use super::parse::{
    DirectAddress, DirectListenTarget, MAX_INTERFACE_NAME, MAX_LISTED_ADDRESSES, MAX_OWN_ADDRESSES,
    MIN_OWN_PORT, address_key, canonical_ip, json_safe_i64, parse_direct_status, sanitize_str,
};
use super::settings::{EffectiveSettings, load_effective_settings, persist_remote_settings};
use super::store::has_persisted_devices_for_active_check;

const MAX_FOUND_ADDRESSES: usize = 16;
const RANDOM_PORT_BASE: u16 = 49_152;
const RANDOM_PORT_MASK: u16 = 0x3fff;

/// One IP address on a local network interface supplied by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub address: IpAddr,
    pub internal: bool,
}

/// Reason a direct TCP listener bind failed, matching `DirectUnavailable['reason']`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindReason {
    PortInUse,
    NotPermitted,
    AddressMissing,
    Other,
}

impl BindReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PortInUse => "port_in_use",
            Self::NotPermitted => "not_permitted",
            Self::AddressMissing => "address_missing",
            Self::Other => "other",
        }
    }

    pub fn from_io_error(err: &io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::AddrInUse => Self::PortInUse,
            io::ErrorKind::PermissionDenied => Self::NotPermitted,
            io::ErrorKind::AddrNotAvailable => Self::AddressMissing,
            _ => Self::Other,
        }
    }
}

/// One failed socket bind attempt reported by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindFailure {
    pub addr: SocketAddr,
    pub reason: BindReason,
}

/// Cold direct-only listener plan for main to bind asynchronously.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub direct_enabled: bool,
    pub computer_name: String,
    pub bind: Vec<SocketAddr>,
    pub port: u16,
    pub random_port: bool,
    pub web: bool,
    pub scoped: bool,
    pub missing: Vec<String>,
    own_addresses: Vec<DirectAddress>,
}

impl Plan {
    pub fn persist_bound_port(&self, profile: &Path, raw: &Value) -> Result<bool, &'static str> {
        if !self.random_port || !self.direct_enabled || self.bind.is_empty() {
            return Ok(false);
        }
        let mut settings = load_effective_settings(profile, raw)?;
        if !settings.remote.enabled
            || !settings.remote.direct.enabled
            || settings.remote.direct.port.is_some()
        {
            return Err("version_conflict");
        }
        settings.remote.direct.port = Some(self.port);
        persist_remote_settings(profile, &settings.raw_map, &settings.remote)?;
        Ok(true)
    }

    /// Builds a validated `DirectStatus` JSON object from actual bound socket addresses
    /// and any bind failures, handling partial binds without widening scoped hosts.
    pub fn status(
        &self,
        bound: &[SocketAddr],
        failures: &[BindFailure],
        interfaces: &[Interface],
    ) -> Result<Value, &'static str> {
        build_status(self, bound, failures, interfaces)
    }
}

/// Plans a pure direct-only cold remote listener from effective settings and current interfaces.
/// Relay preferences are independent of local sockets. A device is never
/// authorized by this plan. Authentication is mandatory on every connection.
pub fn plan(
    profile: &Path,
    raw: &Value,
    interfaces: &[Interface],
) -> Result<Option<Plan>, &'static str> {
    plan_with_rng(profile, raw, interfaces, random_direct_port)
}

fn plan_with_rng(
    profile: &Path,
    raw: &Value,
    interfaces: &[Interface],
    pick_random_port: impl FnOnce() -> Result<u16, &'static str>,
) -> Result<Option<Plan>, &'static str> {
    validate_profile_root(profile)?;
    let effective = load_effective_settings(profile, raw)?;
    build_plan(profile, effective, interfaces, pick_random_port)
}

pub(super) fn build_plan(
    profile: &Path,
    effective: EffectiveSettings,
    interfaces: &[Interface],
    pick_random_port: impl FnOnce() -> Result<u16, &'static str>,
) -> Result<Option<Plan>, &'static str> {
    if !effective.remote.enabled {
        return Ok(None);
    }
    check_hosting_paths(profile)?;
    has_persisted_devices_for_active_check(profile).map_err(|_| OPERATION_RESTRICTED)?;
    let computer_name = effective.remote.name.unwrap_or_else(|| {
        super::parse::normalize_device_name(&super::fs_safe::detect_hostname())
            .unwrap_or_else(|| "Oinas".to_owned())
    });
    let direct = effective.remote.direct;
    let web = direct.web || has_legacy_web_migration(profile, direct.web)?;
    let (port, random_port) = match direct.port {
        Some(p) if p >= MIN_OWN_PORT => (p, false),
        Some(_) => return Err(OPERATION_RESTRICTED),
        None if !direct.enabled => (0, false),
        None => (pick_random_port()?, true),
    };
    let scoped = direct.listen.is_some();
    let (bind, missing) = if !direct.enabled {
        (Vec::new(), Vec::new())
    } else if let Some(targets) = direct.listen {
        let (hosts, missing) = resolve_listen(&targets, interfaces);
        let addrs = hosts
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        (addrs, missing)
    } else {
        let v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port);
        let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
        (vec![v6, v4], Vec::new())
    };

    Ok(Some(Plan {
        direct_enabled: direct.enabled,
        computer_name,
        bind,
        port,
        random_port,
        web: direct.enabled && web,
        scoped,
        missing,
        own_addresses: direct.addresses,
    }))
}

/// Builds a validated `DirectStatus` JSON payload matching `src/shared/host-control.ts`
/// and `src/remote-host/direct.ts` using actual bound socket addresses and bind failures.
pub fn build_status(
    plan: &Plan,
    bound: &[SocketAddr],
    failures: &[BindFailure],
    interfaces: &[Interface],
) -> Result<Value, &'static str> {
    if !plan.direct_enabled {
        return bound
            .is_empty()
            .then(|| json!({ "state": "off" }))
            .ok_or(HOST_START_FAILED);
    }
    if bound.is_empty() {
        return build_failed_status(plan, failures);
    }

    let actual_port = bound[0].port();
    if actual_port == 0 || bound.iter().any(|addr| addr.port() != actual_port) {
        return Err(HOST_START_FAILED);
    }

    let status = if !plan.scoped {
        let v6 = bound
            .iter()
            .any(|a| a.ip() == IpAddr::V6(Ipv6Addr::UNSPECIFIED));
        let v4 = bound
            .iter()
            .any(|a| a.ip() == IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let mut found = find_addresses(interfaces, None, actual_port);
        if v4 && !v6 && bound.iter().all(|a| a.is_ipv4()) {
            found.retain(|a| !a.host.contains(':'));
        }
        let addresses = direct_addresses(&plan.own_addresses, found);
        json!({ "state": "listening", "port": actual_port, "addresses": addresses_to_json(&addresses) })
    } else {
        let planned_set: HashSet<String> =
            plan.bind.iter().map(|a| canonical_ip_str(a.ip())).collect();
        let mut on = Vec::new();
        let mut on_set = HashSet::new();
        for addr in bound {
            let ip_str = canonical_ip_str(addr.ip());
            if !is_listen_ip(addr.ip()) || !planned_set.contains(&ip_str) {
                return Err(OPERATION_RESTRICTED);
            }
            if on_set.insert(ip_str.clone()) && on.len() < MAX_LISTED_ADDRESSES {
                on.push(ip_str);
            }
        }

        let unavailable = collect_scoped_unavailable(plan, &on_set, failures);
        let found = find_addresses(interfaces, Some(&on_set), actual_port);
        let addresses: Vec<DirectAddress> = direct_addresses(&plan.own_addresses, found)
            .into_iter()
            .filter(|addr| !is_unheard_own(addr, interfaces, &on_set, actual_port))
            .collect();
        let mut val = json!({
            "state": "listening",
            "port": actual_port,
            "addresses": addresses_to_json(&addresses),
            "on": on,
        });
        if !unavailable.is_empty() {
            val["unavailable"] = unavailable_to_json(&unavailable);
        }
        val
    };

    parse_direct_status(&status).ok_or(HOST_START_FAILED)?;
    Ok(status)
}

/// Returns `{ "choices": [{ "name", "addresses" }, ...] }` for `hosting.listenChoices`,
/// matching `live-hosting.ts::handleListenChoices`.
pub fn listen_choices(interfaces: &[Interface]) -> Value {
    let mut order: Vec<(String, Vec<String>, HashSet<String>)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for entry in interfaces {
        if !is_listen_ip(entry.address) {
            continue;
        }
        let ip = canonical_ip_str(entry.address);
        let idx = *index.entry(entry.name.as_str()).or_insert_with(|| {
            order.push((entry.name.clone(), Vec::new(), HashSet::new()));
            order.len() - 1
        });
        if order[idx].2.insert(ip.clone()) && order[idx].1.len() < MAX_LISTED_ADDRESSES {
            order[idx].1.push(ip);
        }
    }

    let choices: Vec<Value> = order
        .into_iter()
        .filter_map(|(raw_name, addrs, _)| {
            let name = sanitize_str(&raw_name, MAX_INTERFACE_NAME)?;
            (!addrs.is_empty()).then(|| json!({ "name": name, "addresses": addrs }))
        })
        .collect();
    json!({ "choices": choices })
}

/// True when a remote peer IP belongs to loopback, link-local, or private LAN space,
/// matching `src/remote-host/direct.ts::isLanRemoteAddress`.
pub fn is_lan_remote_addr(addr: IpAddr) -> bool {
    let ip = match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            matches!(a, 127 | 10)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 169 && b == 254)
        }
        IpAddr::V6(v6) => {
            let head = v6.segments()[0];
            v6 == Ipv6Addr::LOCALHOST || (head & 0xfe00) == 0xfc00 || (head & 0xffc0) == 0xfe80
        }
    }
}

fn first_problem(reasons: impl IntoIterator<Item = BindReason>, default: BindReason) -> BindReason {
    reasons
        .into_iter()
        .find(|&r| r != BindReason::AddressMissing)
        .unwrap_or(default)
}

fn build_failed_status(plan: &Plan, failures: &[BindFailure]) -> Result<Value, &'static str> {
    let (reason, unavailable) = if plan.scoped {
        let unavail = collect_scoped_unavailable(plan, &HashSet::new(), failures);
        let reason = first_problem(unavail.iter().map(|(_, r)| *r), BindReason::AddressMissing);
        (reason, unavail)
    } else if failures.is_empty() {
        (BindReason::Other, Vec::new())
    } else {
        let reason = first_problem(
            failures.iter().map(|f| f.reason),
            BindReason::AddressMissing,
        );
        (reason, Vec::new())
    };
    let mut status = json!({ "state": "failed", "port": plan.port, "reason": reason.as_str() });
    if plan.scoped && !unavailable.is_empty() {
        status["unavailable"] = unavailable_to_json(&unavailable);
    }
    parse_direct_status(&status).ok_or(HOST_START_FAILED)?;
    Ok(status)
}

fn collect_scoped_unavailable(
    plan: &Plan,
    on_set: &HashSet<String>,
    failures: &[BindFailure],
) -> Vec<(String, BindReason)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |target: String, reason: BindReason| {
        if out.len() < MAX_LISTED_ADDRESSES && seen.insert(target.clone()) {
            out.push((target, reason));
        }
    };
    for target in &plan.missing {
        push(target.clone(), BindReason::AddressMissing);
    }
    for failure in failures {
        let target = canonical_ip_str(failure.addr.ip());
        if !on_set.contains(&target) {
            push(target, failure.reason);
        }
    }
    // Account for any planned scoped IP that neither bound nor reported a failure.
    for addr in &plan.bind {
        let ip = canonical_ip_str(addr.ip());
        if !on_set.contains(&ip) {
            push(ip, BindReason::Other);
        }
    }
    out
}

fn has_legacy_web_migration(profile: &Path, setting_web: bool) -> Result<bool, &'static str> {
    let path = profile.join("remote").join("gpui-web.json");
    check_profile_path(&path, false)?;
    if setting_web {
        return Ok(false);
    }
    let JsonRead::Ok(Value::Object(obj)) = read_json_file(&path, MAX_SMALL_JSON_BYTES) else {
        return Ok(false);
    };
    Ok(obj.get("version").and_then(json_safe_i64) == Some(1)
        && obj.get("enabled").and_then(Value::as_bool) == Some(true))
}

pub(super) fn random_direct_port() -> Result<u16, &'static str> {
    let mut buf = [0u8; 2];
    getrandom::fill(&mut buf).map_err(|_| HOST_START_FAILED)?;
    // 49152..=65535 has 16384 (2^14) values, so a 14-bit mask is uniform without bias.
    Ok(RANDOM_PORT_BASE + (u16::from_le_bytes(buf) & RANDOM_PORT_MASK))
}

fn canonical_ip_str(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let text = v6.to_string();
            canonical_ip(&text).unwrap_or(text)
        }
    }
}

fn is_listen_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => (1..224).contains(&v4.octets()[0]),
        IpAddr::V6(v6) => {
            let head = v6.segments()[0];
            v6 != Ipv6Addr::UNSPECIFIED
                && v6.to_ipv4_mapped().is_none()
                && (head & 0xffc0) != 0xfe80
                && (head & 0xff00) != 0xff00
        }
    }
}

fn is_unreachable_ip(ip: IpAddr) -> bool {
    if !is_listen_ip(ip) {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 127 || (a == 169 && b == 254) || (a == 198 && matches!(b, 18 | 19))
        }
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST,
    }
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 10
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 100 && (64..=127).contains(&b))
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

// Case-sensitive: container/VM bridges are excluded while Windows Hyper-V vEthernet stays.
fn is_virtual_bridge(name: &str) -> bool {
    const PREFIXES: &[&str] = &["docker", "br-", "virbr", "veth", "vmnet", "vboxnet"];
    PREFIXES.iter().any(|p| name.starts_with(p))
        || name
            .strip_prefix("bridge")
            .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

fn is_vpn_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &["utun", "tun", "tap", "wg", "zt", "ppp", "ipsec"];
    const SUBSTRS: &[&str] = &["tailscale", "wireguard", "zerotier", "openvpn"];
    let lower = name.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.starts_with(p)) || SUBSTRS.iter().any(|s| lower.contains(s))
}

fn resolve_listen(
    targets: &[DirectListenTarget],
    interfaces: &[Interface],
) -> (Vec<IpAddr>, Vec<String>) {
    let mut hosts = Vec::new();
    let mut seen = HashSet::new();
    let mut missing = Vec::new();
    for target in targets {
        let mut matched = false;
        for entry in interfaces.iter().filter(|e| is_listen_ip(e.address)) {
            let hits = match target {
                DirectListenTarget::Address { address } => {
                    canonical_ip_str(entry.address) == *address
                }
                DirectListenTarget::Interface { interface, family } => {
                    entry.name == *interface
                        && match family.as_deref() {
                            None => true,
                            Some("ipv4") => entry.address.is_ipv4(),
                            Some("ipv6") => entry.address.is_ipv6(),
                            Some(_) => false,
                        }
                }
            };
            if hits {
                matched = true;
                if seen.insert(canonical_ip_str(entry.address)) {
                    hosts.push(entry.address);
                }
            }
        }
        if !matched {
            missing.push(target.listen_text());
        }
    }
    (hosts, missing)
}

fn find_addresses(
    interfaces: &[Interface],
    on: Option<&HashSet<String>>,
    port: u16,
) -> Vec<DirectAddress> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for entry in interfaces {
        if entry.internal || is_virtual_bridge(&entry.name) || is_unreachable_ip(entry.address) {
            continue;
        }
        let host = canonical_ip_str(entry.address);
        if on.is_some_and(|set| !set.contains(&host))
            || (!is_vpn_interface(&entry.name) && !is_private_ip(entry.address))
        {
            continue;
        }
        let addr = DirectAddress { host, port };
        if seen.insert(address_key(&addr)) {
            found.push(addr);
            if found.len() >= MAX_FOUND_ADDRESSES {
                break;
            }
        }
    }
    found
}

fn direct_addresses(own: &[DirectAddress], found: Vec<DirectAddress>) -> Vec<DirectAddress> {
    let mut seen = HashSet::new();
    own.iter()
        .take(MAX_OWN_ADDRESSES)
        .cloned()
        .chain(found)
        .filter(|a| seen.insert(address_key(a)))
        .take(MAX_LISTED_ADDRESSES)
        .collect()
}

fn is_unheard_own(
    addr: &DirectAddress,
    ifaces: &[Interface],
    on: &HashSet<String>,
    port: u16,
) -> bool {
    if addr.port != port {
        return false;
    }
    let lower = addr.host.to_ascii_lowercase();
    if lower == "localhost" {
        return !on.contains("127.0.0.1") && !on.contains("::1");
    }
    let Some(ip) = canonical_ip(&lower) else {
        return false;
    };
    !on.contains(&ip)
        && (ip == "::1"
            || ip.starts_with("127.")
            || ifaces.iter().any(|e| canonical_ip_str(e.address) == ip))
}

fn addresses_to_json(addrs: &[DirectAddress]) -> Value {
    addrs
        .iter()
        .map(|a| json!({ "host": a.host, "port": a.port }))
        .collect()
}

fn unavailable_to_json(entries: &[(String, BindReason)]) -> Value {
    entries
        .iter()
        .map(|(t, r)| json!({ "target": t, "reason": r.as_str() }))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;
    use crate::desktop::hosting::Hosting;

    fn iface(name: &str, ip: &str, internal: bool) -> Interface {
        Interface {
            name: name.to_owned(),
            address: ip.parse().unwrap(),
            internal,
        }
    }

    fn sa(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn pure_direct_settings(direct: Value) -> Value {
        json!({
            "version": 1,
            "cloud": { "enabled": false },
            "hosting": {
                "enabled": true,
                "name": "LabMac",
                "direct": direct,
            }
        })
    }

    #[test]
    fn disabled_remote_returns_none_without_creating_files() {
        let dir = tempdir().unwrap();
        let profile = dir.path().join("profile");
        fs::create_dir(&profile).unwrap();

        let planned = plan(&profile, &json!({}), &[]).unwrap();
        assert_eq!(planned, None);
        assert!(!profile.join("remote").exists());
    }

    #[test]
    fn relay_settings_and_existing_devices_do_not_bypass_scope_or_bind_checks() {
        let dir = tempdir().unwrap();
        let profile = dir.path();

        // Cloud community relay active (default cloud: true, communityRelay: true).
        let with_cloud = json!({ "version": 1, "hosting": { "enabled": true } });
        assert!(
            plan(profile, &with_cloud, &[])
                .unwrap()
                .unwrap()
                .direct_enabled
        );

        // Cloud off, own relay enabled.
        let with_own = json!({
            "version": 1,
            "cloud": { "enabled": false },
            "hosting": {
                "enabled": true,
                "ownRelays": [{
                    "id": "home",
                    "name": "Home",
                    "url": "https://relay.example.com",
                    "pin": null,
                    "enabled": true
                }]
            }
        });
        assert!(
            plan(profile, &with_own, &[])
                .unwrap()
                .unwrap()
                .direct_enabled
        );

        // Privileged configured port (< 1024).
        let low_port = pure_direct_settings(json!({
            "enabled": true,
            "web": false,
            "port": 443,
            "addresses": [],
            "listen": null
        }));
        assert_eq!(plan(profile, &low_port, &[]), Err(OPERATION_RESTRICTED));

        // Persisted paired device on disk.
        let valid_direct = pure_direct_settings(json!({
            "enabled": true,
            "web": false,
            "port": 55123,
            "addresses": [],
            "listen": null
        }));
        fs::create_dir_all(profile.join("remote")).unwrap();
        fs::write(
            profile.join("remote").join("devices.json"),
            r#"{"version":1,"devices":[{"id":"0123456789abcdef0123456789abcdef"}],"removed":[]}"#,
        )
        .unwrap();
        assert_eq!(
            plan(profile, &valid_direct, &[]).unwrap().unwrap().port,
            55123
        );
        fs::write(profile.join("remote").join("devices.json"), b"invalid").unwrap();
        assert_eq!(plan(profile, &valid_direct, &[]), Err(OPERATION_RESTRICTED));
        fs::remove_file(profile.join("remote").join("devices.json")).unwrap();

        // Legacy gpui-web.json opt-in needing settings migration.
        fs::write(
            profile.join("remote").join("gpui-web.json"),
            r#"{"version":1,"enabled":true}"#,
        )
        .unwrap();
        assert!(plan(profile, &valid_direct, &[]).unwrap().unwrap().web);
        fs::remove_file(profile.join("remote").join("gpui-web.json")).unwrap();

        // Once cleared, pure direct succeeds without creating any files.
        assert!(plan(profile, &valid_direct, &[]).unwrap().is_some());

        // Relative profile path is rejected cleanly.
        assert_eq!(
            plan(Path::new("relative-profile"), &valid_direct, &[]),
            Err("operation_restricted")
        );
    }

    #[test]
    fn settings_json_on_disk_overrides_caller_raw_and_random_port_semantics() {
        let dir = tempdir().unwrap();
        let profile = dir.path();

        let unset_port = pure_direct_settings(json!({
            "enabled": true,
            "web": true,
            "port": null,
            "addresses": [],
            "listen": null
        }));
        let p = plan(profile, &unset_port, &[]).unwrap().unwrap();
        assert!(p.direct_enabled);
        assert!(p.random_port);
        assert!(p.web);
        assert!(!p.scoped);
        assert!(p.port >= RANDOM_PORT_BASE);
        assert_eq!(
            p.bind,
            vec![
                SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), p.port),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), p.port),
            ]
        );

        // Deterministic RNG hook verifies exact random port wiring.
        let det = plan_with_rng(profile, &unset_port, &[], || Ok(51234))
            .unwrap()
            .unwrap();
        assert_eq!(det.port, 51234);
        assert!(det.random_port);
        assert!(det.persist_bound_port(profile, &unset_port).unwrap());
        let restored = plan(profile, &unset_port, &[]).unwrap().unwrap();
        assert_eq!(restored.port, 51234);
        assert!(!restored.random_port);
        assert!(!restored.persist_bound_port(profile, &unset_port).unwrap());

        // Persisted settings.json takes precedence over caller raw.
        let fixed = pure_direct_settings(json!({
            "enabled": true,
            "web": false,
            "port": 52488,
            "addresses": [{ "host": "Direct.Example.org", "port": 52488 }],
            "listen": null
        }));
        fs::write(
            profile.join("settings.json"),
            serde_json::to_string(&fixed).unwrap(),
        )
        .unwrap();
        let p_disk = plan(profile, &json!({}), &[]).unwrap().unwrap();
        assert_eq!(
            det.persist_bound_port(profile, &unset_port),
            Err("version_conflict")
        );
        assert_eq!(
            plan(profile, &unset_port, &[]).unwrap().unwrap().port,
            52488
        );
        assert!(!p_disk.random_port);
        assert!(!p_disk.web);
        assert_eq!(p_disk.port, 52488);
        assert_eq!(p_disk.bind, vec![sa("[::]:52488"), sa("0.0.0.0:52488")]);
    }

    #[test]
    fn direct_disabled_with_remote_enabled_plans_off_without_sockets() {
        let dir = tempdir().unwrap();
        let profile = dir.path();
        let raw = pure_direct_settings(json!({
            "enabled": false,
            "web": true,
            "port": 55123,
            "addresses": [],
            "listen": null
        }));
        let p = plan(profile, &raw, &[]).unwrap().unwrap();
        assert!(!p.direct_enabled);
        assert!(!p.web);
        assert!(p.bind.is_empty());
        assert_eq!(p.status(&[], &[], &[]).unwrap(), json!({ "state": "off" }));
        assert_eq!(
            p.status(&[sa("127.0.0.1:55123")], &[], &[]),
            Err(HOST_START_FAILED)
        );
    }

    #[test]
    fn scoped_bindings_resolve_targets_handle_partial_bind_and_never_widen() {
        let dir = tempdir().unwrap();
        let profile = dir.path();
        let ifaces = vec![
            iface("en0", "192.168.1.8", false),
            iface("en0", "fe80::1", false),
            iface("ts0", "100.64.0.1", false),
            iface("ts0", "fd7a::1", false),
            iface("odd", "0.0.0.0", false),
            iface("odd", "::", false),
            iface("odd", "::ffff:1.2.3.4", false),
            iface("odd", "224.0.0.1", false),
        ];

        // Mixed interface + missing address.
        let raw = pure_direct_settings(json!({
            "enabled": true,
            "web": false,
            "port": 55123,
            "addresses": [
                { "host": "192.168.1.8", "port": 55123 },
                { "host": "localhost", "port": 55123 },
                { "host": "100.64.0.1", "port": 55123 },
                { "host": "203.0.113.5", "port": 55123 },
                { "host": "frp.example.com", "port": 55123 },
                { "host": "192.168.1.8", "port": 7000 }
            ],
            "listen": [{ "interface": "ts0" }, { "address": "10.0.0.9" }]
        }));
        let p = plan(profile, &raw, &ifaces).unwrap().unwrap();
        assert!(p.scoped);
        assert_eq!(p.bind, vec![sa("100.64.0.1:55123"), sa("[fd7a::1]:55123")]);
        assert_eq!(p.missing, vec!["10.0.0.9"]);

        // Partial bind: 100.64.0.1 succeeded, fd7a::1 failed with port_in_use.
        let status = p
            .status(
                &[sa("100.64.0.1:55123")],
                &[BindFailure {
                    addr: sa("[fd7a::1]:55123"),
                    reason: BindReason::PortInUse,
                }],
                &ifaces,
            )
            .unwrap();
        assert_eq!(status["state"], "listening");
        assert_eq!(status["port"], 55123);
        assert_eq!(status["on"], json!(["100.64.0.1"]));
        assert_eq!(
            status["unavailable"],
            json!([
                { "target": "10.0.0.9", "reason": "address_missing" },
                { "target": "fd7a::1", "reason": "port_in_use" },
            ])
        );
        // Unheard own addresses on this machine (192.168.1.8:55123, localhost:55123) drop,
        // while heard own (100.64.0.1), external (203.0.113.5, frp.example.com), and
        // other-port (192.168.1.8:7000) stay.
        assert_eq!(
            status["addresses"],
            json!([
                { "host": "100.64.0.1", "port": 55123 },
                { "host": "203.0.113.5", "port": 55123 },
                { "host": "frp.example.com", "port": 55123 },
                { "host": "192.168.1.8", "port": 7000 },
            ])
        );

        // Unaccounted planned IP in partial bind is reported as "other" (no false full success).
        let unaccounted = p.status(&[sa("100.64.0.1:55123")], &[], &ifaces).unwrap();
        assert_eq!(
            unaccounted["unavailable"],
            json!([
                { "target": "10.0.0.9", "reason": "address_missing" },
                { "target": "fd7a::1", "reason": "other" },
            ])
        );

        // Total scoped failure picks first non-address_missing reason and keeps unavailable list.
        let total_fail = p
            .status(
                &[],
                &[
                    BindFailure {
                        addr: sa("100.64.0.1:55123"),
                        reason: BindReason::NotPermitted,
                    },
                    BindFailure {
                        addr: sa("[fd7a::1]:55123"),
                        reason: BindReason::PortInUse,
                    },
                ],
                &ifaces,
            )
            .unwrap();
        assert_eq!(total_fail["state"], "failed");
        assert_eq!(total_fail["port"], 55123);
        assert_eq!(total_fail["reason"], "not_permitted");
        assert_eq!(
            total_fail["unavailable"],
            json!([
                { "target": "10.0.0.9", "reason": "address_missing" },
                { "target": "100.64.0.1", "reason": "not_permitted" },
                { "target": "fd7a::1", "reason": "port_in_use" },
            ])
        );

        // Integrates cleanly with Hosting::service active direct status.
        let mut hosting = Hosting::default();
        let snap = hosting
            .service(profile, &raw, &json!({ "action": "status" }), Some(&status))
            .unwrap();
        assert_eq!(snap["enabled"], true);
        assert_eq!(snap["state"], "listening");
        assert_eq!(snap["listenOn"], json!(["100.64.0.1"]));

        // Refuses wildcard or unplanned host in scoped status (never widen).
        assert_eq!(
            p.status(&[sa("0.0.0.0:55123")], &[], &ifaces),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            p.status(&[sa("192.168.1.8:55123")], &[], &ifaces),
            Err(OPERATION_RESTRICTED)
        );

        // Family-filtered interface target.
        let v4_only = pure_direct_settings(json!({
            "enabled": true,
            "web": false,
            "port": 55123,
            "addresses": [],
            "listen": [{ "interface": "ts0", "family": "ipv4" }]
        }));
        let p_v4 = plan(profile, &v4_only, &ifaces).unwrap().unwrap();
        assert_eq!(p_v4.bind, vec![sa("100.64.0.1:55123")]);

        // Empty listen list or interface with only wildcards/link-local never widens.
        for listen in [json!([]), json!([{ "interface": "odd" }])] {
            let empty_raw = pure_direct_settings(json!({
                "enabled": true,
                "web": false,
                "port": 55123,
                "addresses": [],
                "listen": listen
            }));
            let p_empty = plan(profile, &empty_raw, &ifaces).unwrap().unwrap();
            assert!(p_empty.scoped);
            assert!(p_empty.bind.is_empty());
            let failed = p_empty.status(&[], &[], &ifaces).unwrap();
            assert_eq!(failed["state"], "failed");
            assert_eq!(failed["port"], 55123);
            assert_eq!(failed["reason"], "address_missing");
        }
    }

    #[test]
    fn lan_vpn_virtual_bridge_and_link_local_filtering_and_partial_unscoped_bind() {
        let dir = tempdir().unwrap();
        let profile = dir.path();
        let ifaces = vec![
            iface("lo", "127.0.0.1", true),
            iface("lo", "::1", true),
            iface("en0", "192.168.1.42", false),
            iface("en0", "169.254.12.3", false),
            iface("en0", "198.18.0.5", false),
            iface("en0", "203.0.113.9", false),
            iface("en0", "fe80::1", false),
            iface("en0", "fd7a:115c::2", false),
            iface("docker0", "172.17.0.1", false),
            iface("bridge0", "192.168.64.1", false),
            iface("vEthernet (Default Switch)", "172.20.0.5", false),
            iface("tailscale0", "100.64.0.9", false),
            iface("wg0", "198.51.100.7", false),
        ];

        let raw = pure_direct_settings(json!({
            "enabled": true,
            "web": false,
            "port": null,
            "addresses": [],
            "listen": null
        }));
        let p = plan_with_rng(profile, &raw, &ifaces, || Ok(54000))
            .unwrap()
            .unwrap();

        // Dual-stack or full bind uses actual bound port (even if caller bound ephemeral port).
        let dual = p.status(&[sa("[::]:59001")], &[], &ifaces).unwrap();
        assert_eq!(dual["state"], "listening");
        assert_eq!(dual["port"], 59001);
        assert!(dual.get("on").is_none());
        assert!(dual.get("unavailable").is_none());
        assert_eq!(
            dual["addresses"],
            json!([
                { "host": "192.168.1.42", "port": 59001 },
                { "host": "fd7a:115c::2", "port": 59001 },
                { "host": "172.20.0.5", "port": 59001 },
                { "host": "100.64.0.9", "port": 59001 },
                { "host": "198.51.100.7", "port": 59001 },
            ])
        );

        // Partial unscoped bind where only IPv4 wildcard bound drops IPv6 found addresses.
        let v4_partial = p
            .status(
                &[sa("0.0.0.0:54000")],
                &[BindFailure {
                    addr: sa("[::]:54000"),
                    reason: BindReason::AddressMissing,
                }],
                &ifaces,
            )
            .unwrap();
        assert_eq!(v4_partial["state"], "listening");
        assert_eq!(
            v4_partial["addresses"],
            json!([
                { "host": "192.168.1.42", "port": 54000 },
                { "host": "172.20.0.5", "port": 54000 },
                { "host": "100.64.0.9", "port": 54000 },
                { "host": "198.51.100.7", "port": 54000 },
            ])
        );

        // Complete unscoped failure prioritizes non-address_missing reason and omits unavailable.
        let failed = p
            .status(
                &[],
                &[
                    BindFailure {
                        addr: sa("[::]:54000"),
                        reason: BindReason::AddressMissing,
                    },
                    BindFailure {
                        addr: sa("0.0.0.0:54000"),
                        reason: BindReason::PortInUse,
                    },
                ],
                &ifaces,
            )
            .unwrap();
        assert_eq!(
            failed,
            json!({ "state": "failed", "port": 54000, "reason": "port_in_use" })
        );

        // Mismatched or zero actual ports fail closed.
        assert_eq!(
            p.status(&[sa("0.0.0.0:54000"), sa("[::]:54001")], &[], &ifaces),
            Err(HOST_START_FAILED)
        );
        assert_eq!(
            p.status(&[sa("0.0.0.0:0")], &[], &ifaces),
            Err(HOST_START_FAILED)
        );
    }

    #[test]
    fn listen_choices_filters_invalid_ips_dedups_and_sanitizes_names() {
        let ifaces = vec![
            iface("en0", "192.168.1.42", false),
            iface("en0", "192.168.1.42", false),
            iface("en0", "fe80::1", false),
            iface("en0", "0.0.0.0", false),
            iface("en0", "::ffff:192.168.1.42", false),
            iface("lo", "127.0.0.1", true),
            iface("tailscale0", "100.64.0.9", false),
            iface("tailscale0", "fd7a::1", false),
            iface("bad\tname\n", "10.0.0.2", false),
            iface("https://kettu.sh/pair#secret", "10.0.0.3", false),
            iface("only-link-local", "fe80::2", false),
        ];

        assert_eq!(
            listen_choices(&ifaces),
            json!({
                "choices": [
                    { "name": "en0", "addresses": ["192.168.1.42"] },
                    { "name": "lo", "addresses": ["127.0.0.1"] },
                    { "name": "tailscale0", "addresses": ["100.64.0.9", "fd7a::1"] },
                    { "name": "bad name", "addresses": ["10.0.0.2"] },
                ]
            })
        );
    }

    #[test]
    fn lan_remote_addr_and_io_error_reason_mapping() {
        assert!(is_lan_remote_addr(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(is_lan_remote_addr(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(is_lan_remote_addr(IpAddr::V4(Ipv4Addr::new(172, 16, 1, 1))));
        assert!(is_lan_remote_addr(IpAddr::V4(Ipv4Addr::new(
            192, 168, 1, 2
        ))));
        assert!(is_lan_remote_addr(IpAddr::V4(Ipv4Addr::new(
            169, 254, 1, 1
        ))));
        assert!(!is_lan_remote_addr(IpAddr::V4(Ipv4Addr::new(
            203, 0, 113, 1
        ))));
        assert!(is_lan_remote_addr("::ffff:192.168.1.2".parse().unwrap()));
        assert!(!is_lan_remote_addr("::ffff:203.0.113.1".parse().unwrap()));
        assert!(is_lan_remote_addr("::1".parse().unwrap()));
        assert!(is_lan_remote_addr("fd00::1".parse().unwrap()));
        assert!(is_lan_remote_addr("fe80::1".parse().unwrap()));
        assert!(!is_lan_remote_addr("2001:db8::1".parse().unwrap()));

        assert_eq!(
            BindReason::from_io_error(&io::Error::from(io::ErrorKind::AddrInUse)),
            BindReason::PortInUse
        );
        assert_eq!(
            BindReason::from_io_error(&io::Error::from(io::ErrorKind::PermissionDenied)),
            BindReason::NotPermitted
        );
        assert_eq!(
            BindReason::from_io_error(&io::Error::from(io::ErrorKind::AddrNotAvailable)),
            BindReason::AddressMissing
        );
        assert_eq!(
            BindReason::from_io_error(&io::Error::from(io::ErrorKind::Other)),
            BindReason::Other
        );
    }
}
