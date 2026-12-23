//! Pure network topology model mirroring `src/shared/remote/topology.ts` and
//! `src/shared/remote/topology-relays.ts`. Keeps all graph derivation, failover
//! ordering, disconnect planning, and path-change detection deterministic and testable.
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{
    hosts_live::{
        self, HostConnState, StopReason,
        incoming::{self, DeviceSession},
    },
    ui::Theme,
};

use super::{Scope, WireFleetSession};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PathKind {
    Direct,
    P2p,
    Ssh,
    Own,
    Official,
    Community,
    Main,
}

pub(crate) const LEGEND_ORDER: &[PathKind] = &[
    PathKind::Direct,
    PathKind::P2p,
    PathKind::Ssh,
    PathKind::Own,
    PathKind::Official,
    PathKind::Community,
    PathKind::Main,
];

impl PathKind {
    pub(crate) fn from_via(via: &str) -> Self {
        match via {
            "lan-direct" | "direct" | "lan" => Self::Direct,
            "p2p" => Self::P2p,
            "ssh" => Self::Ssh,
            "own-relay" | "own" => Self::Own,
            "official-relay" | "official" => Self::Official,
            "community-relay" | "community" => Self::Community,
            "main-relay" | "main" => Self::Main,
            _ => Self::Direct,
        }
    }

    pub(crate) fn token(self) -> &'static str {
        match self {
            Self::Direct => "topo-direct",
            Self::P2p => "topo-p2p",
            Self::Ssh => "topo-ssh",
            Self::Own => "topo-own",
            Self::Official => "topo-official",
            Self::Community => "topo-community",
            Self::Main => "topo-main",
        }
    }

    pub(crate) fn legend_label(self, t: Theme) -> &'static str {
        match self {
            Self::Direct => t.setting("remote.topology.legend.direct"),
            Self::P2p => t.setting("remote.topology.legend.p2p"),
            Self::Ssh => t.setting("remote.topology.legend.ssh"),
            Self::Own => t.setting("remote.topology.legend.own"),
            Self::Official => t.setting("remote.topology.legend.official"),
            Self::Community => t.setting("remote.topology.legend.community"),
            Self::Main => t.setting("remote.topology.legend.main"),
        }
    }

    pub(crate) fn short_label(self, t: Theme) -> &'static str {
        match self {
            Self::Direct => t.setting("remote.topology.short.direct"),
            Self::P2p => t.setting("remote.topology.short.p2p"),
            Self::Ssh => t.setting("remote.topology.short.ssh"),
            Self::Own => t.setting("remote.topology.short.own"),
            Self::Official => t.setting("remote.topology.short.official"),
            Self::Community => t.setting("remote.topology.short.community"),
            Self::Main => t.setting("remote.topology.short.main"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum RelayPool {
    Main,
    Community,
    Official,
    Own,
}

pub(crate) const POOL_BAND_ORDER: &[RelayPool] = &[
    RelayPool::Main,
    RelayPool::Community,
    RelayPool::Official,
    RelayPool::Own,
];

pub(crate) const POOL_INSPECTOR_ORDER: &[RelayPool] = &[
    RelayPool::Official,
    RelayPool::Community,
    RelayPool::Own,
    RelayPool::Main,
];

impl RelayPool {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw {
            "own" | "own-relay" => Self::Own,
            "official" | "official-relay" => Self::Official,
            "main" | "main-relay" => Self::Main,
            _ => Self::Community,
        }
    }

    pub(crate) fn node_id(self) -> &'static str {
        match self {
            Self::Main => "relays:main",
            Self::Community => "relays:community",
            Self::Official => "relays:official",
            Self::Own => "relays:own",
        }
    }

    pub(crate) fn from_node_id(id: &str) -> Option<Self> {
        match id {
            "relays:main" => Some(Self::Main),
            "relays:community" => Some(Self::Community),
            "relays:official" => Some(Self::Official),
            "relays:own" => Some(Self::Own),
            _ => None,
        }
    }

    pub(crate) fn path_kind(self) -> PathKind {
        match self {
            Self::Main => PathKind::Main,
            Self::Community => PathKind::Community,
            Self::Official => PathKind::Official,
            Self::Own => PathKind::Own,
        }
    }

    pub(crate) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::Official => t.setting("remote.topology.path.official"),
            Self::Community => t.setting("remote.topology.path.community"),
            Self::Own => t.setting("remote.topology.path.own"),
            Self::Main => t.setting("remote.topology.path.main"),
        }
    }

    pub(crate) fn rule(self, t: Theme) -> String {
        let base = match self {
            Self::Official => t.setting("remote.topology.rule.official"),
            Self::Community => t.setting("remote.topology.rule.community"),
            Self::Own => t.setting("remote.topology.rule.own"),
            Self::Main => t.setting("remote.topology.rule.main"),
        };
        t.setting("remote.topology.rule.ciphertext")
            .replace("{{rule}}", base)
    }

    pub(crate) fn sign_in_label(self, t: Theme) -> &'static str {
        match self {
            Self::Own => t.setting("remote.topology.signIn.own"),
            Self::Official => t.setting("remote.topology.signIn.official"),
            Self::Community => t.setting("remote.topology.signIn.community"),
            Self::Main => t.setting("remote.topology.signIn.main"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelayState {
    Connected,
    Connecting,
    Standby,
    Down,
}

impl RelayState {
    fn parse(raw: &str) -> Self {
        match raw {
            "connected" | "online" => Self::Connected,
            "connecting" => Self::Connecting,
            "standby" => Self::Standby,
            _ => Self::Down,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Connected => t.setting("remote.topology.relayState.connected"),
            Self::Connecting => t.setting("remote.topology.relayState.connecting"),
            Self::Standby => t.setting("remote.topology.relayState.standby"),
            Self::Down => t.setting("remote.topology.relayState.down"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopoRelay {
    pub(crate) id: String,
    pub(crate) pool: RelayPool,
    pub(crate) name: String,
    pub(crate) rtt: Option<u32>,
    pub(crate) state: RelayState,
    pub(crate) signed_in: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndKind {
    Computer,
    Device,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccountState {
    Available,
    RemoteOff,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FleetReport {
    Ok,
    Offline,
    Old,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopoEnd {
    pub(crate) id: String,
    pub(crate) kind: EndKind,
    pub(crate) name: String,
    pub(crate) kind_or_platform: String,
    pub(crate) system: Option<String>,
    pub(crate) online: bool,
    pub(crate) last_seen: Option<i64>,
    pub(crate) is_self: bool,
    pub(crate) host_id: Option<String>,
    pub(crate) device_id: Option<String>,
    pub(crate) paired_with: Vec<Option<String>>,
    pub(crate) report: Option<FleetReport>,
    pub(crate) candidate_id: Option<String>,
    pub(crate) account: Option<AccountState>,
    pub(crate) disconnected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopoStandby {
    pub(crate) via: String,
    pub(crate) path: PathKind,
    pub(crate) relay_id: Option<String>,
    pub(crate) relay_name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RttScope {
    End,
    Relay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TopoLink {
    pub(crate) id: String,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) via: String,
    pub(crate) path: PathKind,
    pub(crate) relay_id: Option<String>,
    pub(crate) relay_name: Option<String>,
    pub(crate) rtt: Option<u32>,
    pub(crate) rtt_scope: RttScope,
    pub(crate) since: Option<i64>,
    pub(crate) bytes_in: Option<u64>,
    pub(crate) bytes_out: Option<u64>,
    pub(crate) address: Option<String>,
    pub(crate) standby: Option<TopoStandby>,
    pub(crate) signal_relay_id: Option<String>,
    pub(crate) signal_relay_name: Option<String>,
    pub(crate) device_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Topology {
    pub(crate) center: Option<String>,
    pub(crate) ends: Vec<TopoEnd>,
    pub(crate) relays: Vec<TopoRelay>,
    pub(crate) links: Vec<TopoLink>,
    pub(crate) remote_on: bool,
}

impl Topology {
    pub(crate) fn end(&self, id: &str) -> Option<&TopoEnd> {
        self.ends.iter().find(|e| e.id == id)
    }

    pub(crate) fn relay(&self, id: &str) -> Option<&TopoRelay> {
        self.relays.iter().find(|r| r.id == id)
    }

    pub(crate) fn self_id(&self) -> Option<&str> {
        self.ends.iter().find(|e| e.is_self).map(|e| e.id.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PoolNode {
    pub(crate) id: &'static str,
    pub(crate) pool: RelayPool,
    pub(crate) relays: Vec<TopoRelay>,
    pub(crate) idle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DisconnectPlan {
    Drop {
        device_id: Option<String>,
        host_id: Option<String>,
    },
    IsSelf,
    Elsewhere {
        at_name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkDirection {
    Here,
    Both,
    There(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PathChange {
    RelayDown {
        relay_name: String,
    },
    LinkMoved {
        end_name: String,
        path: PathKind,
        via: String,
        from_relay_down: bool,
        from_relay_name: Option<String>,
        to_relay_name: Option<String>,
    },
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn relay_key(pool: RelayPool, name: &str) -> String {
    format!(
        "relay:{}:{}",
        match pool {
            RelayPool::Main => "main",
            RelayPool::Community => "community",
            RelayPool::Official => "official",
            RelayPool::Own => "own",
        },
        name.trim().to_ascii_lowercase()
    )
}

fn ensure_relay(
    relays: &mut BTreeMap<String, TopoRelay>,
    pool: RelayPool,
    name: &str,
    rtt: Option<u32>,
    state: RelayState,
    signed_in_node: Option<&str>,
) -> String {
    let display = if name.trim().is_empty() {
        match pool {
            RelayPool::Main => "Main",
            RelayPool::Own => "Self-hosted",
            RelayPool::Official => "Premium",
            RelayPool::Community => "Sponsor",
        }
    } else {
        name.trim()
    };
    let id = relay_key(pool, display);
    let entry = relays.entry(id.clone()).or_insert_with(|| TopoRelay {
        id: id.clone(),
        pool,
        name: display.to_owned(),
        rtt,
        state,
        signed_in: Vec::new(),
    });
    if let Some(node) = signed_in_node
        && state == RelayState::Connected
        && !entry.signed_in.iter().any(|s| s == node)
    {
        entry.signed_in.push(node.to_owned());
    }
    if state == RelayState::Down
        || (entry.state != RelayState::Down && state == RelayState::Connected)
    {
        entry.state = state;
    }
    if entry.rtt.is_none() && rtt.is_some() {
        entry.rtt = rtt;
    }
    id
}

struct ComputerDevices<'a> {
    end_id: String,
    name: &'a str,
    is_self: bool,
    paired_ids: HashSet<&'a str>,
    desktop_devices: Vec<(&'a str, &'a str)>,
}

fn resolve_computer_of_device(
    device_id: &str,
    device_name: &str,
    device_kind: &str,
    self_device_id: Option<&str>,
    computers: &[ComputerDevices<'_>],
) -> Option<String> {
    if let Some(sid) = self_device_id
        && device_id == sid
        && let Some(self_comp) = computers.iter().find(|c| c.is_self)
        && !self_comp.paired_ids.contains(device_id)
    {
        return Some(self_comp.end_id.clone());
    }
    if device_kind != "desktop" {
        return None;
    }
    let mut matches = computers.iter().filter(|c| same_name(c.name, device_name));
    let matched = matches.next()?;
    if matches.next().is_some() || matched.paired_ids.contains(device_id) {
        return None;
    }
    if matched.is_self
        && let Some(sid) = self_device_id
        && computers.iter().any(|c| c.paired_ids.contains(sid))
    {
        return None;
    }
    let has_twin = computers.iter().any(|c| {
        c.desktop_devices.iter().any(|&(other_id, other_name)| {
            other_id != device_id && same_name(other_name, device_name)
        })
    });
    (!has_twin).then(|| matched.end_id.clone())
}

struct DeviceEndSpec<'a> {
    device_id: &'a str,
    name: &'a str,
    kind: &'a str,
    platform: &'a str,
    online: bool,
    last_connected_at: Option<i64>,
    host_id: Option<String>,
}

fn upsert_device_end(ends: &mut Vec<TopoEnd>, spec: DeviceEndSpec<'_>) -> String {
    let id = format!("device:{}", spec.device_id);
    if let Some(existing) = ends.iter_mut().find(|e| e.id == id) {
        existing.online |= spec.online;
        if let Some(ts) = spec.last_connected_at {
            existing.last_seen = Some(existing.last_seen.unwrap_or(0).max(ts));
        }
        if !existing.paired_with.contains(&spec.host_id) {
            if spec.host_id.is_none() {
                existing.paired_with.insert(0, None);
            } else {
                existing.paired_with.push(spec.host_id);
            }
        }
        return id;
    }
    ends.push(TopoEnd {
        id: id.clone(),
        kind: EndKind::Device,
        name: spec.name.to_owned(),
        kind_or_platform: if spec.kind.is_empty() {
            spec.platform.to_owned()
        } else {
            spec.kind.to_owned()
        },
        system: (!spec.platform.is_empty()).then(|| spec.platform.to_owned()),
        online: spec.online,
        last_seen: spec.last_connected_at,
        is_self: false,
        host_id: None,
        device_id: Some(spec.device_id.to_owned()),
        paired_with: vec![spec.host_id],
        report: None,
        candidate_id: None,
        account: None,
        disconnected: false,
    });
    id
}

struct SessionLinkSpec<'a> {
    from_id: String,
    to_id: &'a str,
    device: &'a str,
    via: &'a str,
    relay: Option<&'a str>,
    address: Option<&'a str>,
    rtt: Option<u32>,
    since: i64,
    bytes_in: u64,
    bytes_out: u64,
    standby: Option<&'a incoming::SessionPath>,
}

fn push_session_link(
    links: &mut Vec<TopoLink>,
    relays: &mut BTreeMap<String, TopoRelay>,
    spec: SessionLinkSpec<'_>,
) {
    let path = PathKind::from_via(spec.via);
    let relay_id = spec.relay.and_then(|r| {
        let pool = relay_pool_of_via(spec.via)?;
        Some(ensure_relay(
            relays,
            pool,
            r,
            spec.rtt,
            RelayState::Connected,
            Some(spec.to_id),
        ))
    });
    let standby = spec.standby.map(|st| {
        let st_path = PathKind::from_via(&st.via);
        let st_relay_id = st.relay.as_deref().and_then(|r| {
            let pool = relay_pool_of_via(&st.via)?;
            Some(ensure_relay(
                relays,
                pool,
                r,
                None,
                RelayState::Standby,
                None,
            ))
        });
        TopoStandby {
            via: st.via.clone(),
            path: st_path,
            relay_id: st_relay_id,
            relay_name: st.relay.clone(),
        }
    });
    let (signal_relay_id, signal_relay_name) = if spec.via == "p2p" {
        (
            standby.as_ref().and_then(|s| s.relay_id.clone()),
            standby.as_ref().and_then(|s| s.relay_name.clone()),
        )
    } else {
        (None, None)
    };
    let to_id = spec.to_id.to_owned();
    links.push(TopoLink {
        id: format!("{}>{to_id}", spec.from_id),
        from: spec.from_id,
        to: to_id,
        via: spec.via.to_owned(),
        path,
        relay_id,
        relay_name: spec.relay.map(str::to_owned),
        rtt: spec.rtt,
        rtt_scope: RttScope::End,
        since: (spec.since > 0).then_some(spec.since),
        bytes_in: Some(spec.bytes_in),
        bytes_out: Some(spec.bytes_out),
        address: spec.address.map(str::to_owned),
        standby,
        signal_relay_id,
        signal_relay_name,
        device_id: Some(spec.device.to_owned()),
    });
}

pub(crate) fn build_topology(
    incoming: Option<&incoming::Snapshot>,
    hosts: Option<&hosts_live::Snapshot>,
    scope: Scope,
    fallback_name: &str,
    self_os: &str,
) -> Topology {
    let fleet = scope == Scope::Fleet;
    let local_id = "computer:local".to_owned();
    let self_name = incoming
        .map(|s| s.name.as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(fallback_name)
        .to_owned();
    let remote_on = incoming.is_some_and(|s| s.enabled);
    let self_device_id = hosts.and_then(|h| h.self_device_id.as_deref());

    let mut ends: Vec<TopoEnd> = vec![TopoEnd {
        id: local_id.clone(),
        kind: EndKind::Computer,
        name: self_name.clone(),
        kind_or_platform: self_os.to_owned(),
        system: None,
        online: true,
        last_seen: None,
        is_self: true,
        host_id: None,
        device_id: None,
        paired_with: Vec::new(),
        report: fleet.then_some(if incoming.is_some() {
            FleetReport::Ok
        } else {
            FleetReport::Offline
        }),
        candidate_id: None,
        account: None,
        disconnected: false,
    }];
    let mut relays: BTreeMap<String, TopoRelay> = BTreeMap::new();
    let mut links: Vec<TopoLink> = Vec::new();

    // Build computer directory for accurate bidirectional device-to-computer resolution.
    let mut computers: Vec<ComputerDevices<'_>> = Vec::new();
    computers.push(ComputerDevices {
        end_id: local_id.clone(),
        name: &self_name,
        is_self: true,
        paired_ids: incoming
            .map(|inc| inc.devices.iter().map(|d| d.id.as_str()).collect())
            .unwrap_or_default(),
        desktop_devices: incoming
            .map(|inc| {
                inc.devices
                    .iter()
                    .filter(|d| d.kind == "desktop")
                    .map(|d| (d.id.as_str(), d.name.as_str()))
                    .collect()
            })
            .unwrap_or_default(),
    });

    // 1. Add known outbound computers from HostsService.
    if let Some(h_snap) = hosts {
        for host in &h_snap.hosts {
            if host.stop_reason == Some(StopReason::OtherAccount) {
                continue;
            }
            let end_id = format!("computer:{}", host.id);
            let is_online = host.online && host.state == HostConnState::Online;
            let report = fleet.then_some(if is_online {
                match host.fleet_status.as_ref() {
                    Some(fs) if fs.report == "ok" => FleetReport::Ok,
                    Some(_) => FleetReport::Old,
                    None => FleetReport::Offline,
                }
            } else {
                FleetReport::Offline
            });
            let fs = (fleet && is_online)
                .then_some(host.fleet_status.as_ref())
                .flatten();
            computers.push(ComputerDevices {
                end_id: end_id.clone(),
                name: &host.name,
                is_self: false,
                paired_ids: fs
                    .map(|s| s.devices.iter().map(|d| d.id.as_str()).collect())
                    .unwrap_or_default(),
                desktop_devices: fs
                    .map(|s| {
                        s.devices
                            .iter()
                            .filter(|d| d.kind == "desktop")
                            .map(|d| (d.id.as_str(), d.name.as_str()))
                            .collect()
                    })
                    .unwrap_or_default(),
            });
            ends.push(TopoEnd {
                id: end_id,
                kind: EndKind::Computer,
                name: host.name.clone(),
                kind_or_platform: host.platform.clone(),
                system: None,
                online: is_online,
                last_seen: host.last_online_at,
                is_self: false,
                host_id: Some(host.id.clone()),
                device_id: None,
                paired_with: Vec::new(),
                report,
                candidate_id: None,
                account: None,
                disconnected: host.disconnected,
            });
        }
        // Add client-known relay nodes.
        for node in &h_snap.relay_nodes {
            let pool = if node.id == "main" {
                RelayPool::Main
            } else {
                RelayPool::parse(&node.kind)
            };
            let label = node
                .name
                .clone()
                .unwrap_or_else(|| node.id.to_ascii_uppercase());
            let state = if node.active {
                RelayState::Connected
            } else {
                RelayState::Standby
            };
            ensure_relay(&mut relays, pool, &label, node.rtt, state, None);
        }
    }

    // 2. Add local host relays and inbound device sessions from HostingService.
    if let Some(inc) = incoming {
        for pool_info in &inc.relay.pools {
            if !pool_info.enabled {
                continue;
            }
            let pool = if pool_info.slot.starts_with("own:") {
                RelayPool::Own
            } else {
                RelayPool::parse(&pool_info.slot)
            };
            if pool_info.nodes.is_empty() {
                let label = pool_info
                    .alias
                    .as_deref()
                    .or(pool_info.name.as_deref())
                    .or(pool_info.url.as_deref())
                    .unwrap_or(&pool_info.slot);
                let state = RelayState::parse(&pool_info.state);
                ensure_relay(
                    &mut relays,
                    pool,
                    label,
                    pool_info.rtt,
                    state,
                    Some(&local_id),
                );
            } else {
                for node in &pool_info.nodes {
                    let state = RelayState::parse(&node.state);
                    ensure_relay(
                        &mut relays,
                        pool,
                        &node.name,
                        node.rtt,
                        state,
                        Some(&local_id),
                    );
                }
            }
        }

        let sessions: HashMap<&str, &DeviceSession> = inc
            .sessions
            .iter()
            .map(|sess| (sess.device.as_str(), sess))
            .collect();

        for device in &inc.devices {
            let matched_computer = resolve_computer_of_device(
                &device.id,
                &device.name,
                &device.kind,
                self_device_id,
                &computers,
            );
            let from_id = if let Some(comp_id) = matched_computer {
                if let Some(end) = ends.iter_mut().find(|e| e.id == comp_id) {
                    end.device_id = Some(device.id.clone());
                    end.online |= device.online;
                }
                comp_id
            } else {
                upsert_device_end(
                    &mut ends,
                    DeviceEndSpec {
                        device_id: &device.id,
                        name: &device.name,
                        kind: &device.kind,
                        platform: &device.platform,
                        online: device.online,
                        last_connected_at: device.last_connected_at,
                        host_id: None,
                    },
                )
            };

            if let Some(sess) = sessions.get(device.id.as_str()) {
                push_session_link(
                    &mut links,
                    &mut relays,
                    SessionLinkSpec {
                        from_id,
                        to_id: &local_id,
                        device: &sess.device,
                        via: &sess.via,
                        relay: sess.relay.as_deref(),
                        address: sess.address.as_deref(),
                        rtt: sess.rtt,
                        since: sess.since,
                        bytes_in: sess.bytes_in,
                        bytes_out: sess.bytes_out,
                        standby: sess.standby.as_ref(),
                    },
                );
            }
        }
    }

    // 2b. In Fleet scope, add each online host's reported relays, devices, and sessions.
    if fleet && let Some(h_snap) = hosts {
        for host in &h_snap.hosts {
            if !host.online
                || host.state != HostConnState::Online
                || host.stop_reason == Some(StopReason::OtherAccount)
            {
                continue;
            }
            let Some(fs) = &host.fleet_status else {
                continue;
            };
            let host_end_id = format!("computer:{}", host.id);
            for relay in &fs.relays {
                let pool = RelayPool::parse(&relay.pool);
                let state = RelayState::parse(&relay.state);
                ensure_relay(
                    &mut relays,
                    pool,
                    &relay.name,
                    relay.rtt,
                    state,
                    Some(&host_end_id),
                );
            }
            let sessions: HashMap<&str, &WireFleetSession> = fs
                .sessions
                .iter()
                .map(|sess| (sess.device.as_str(), sess))
                .collect();
            for device in &fs.devices {
                let matched_computer = resolve_computer_of_device(
                    &device.id,
                    &device.name,
                    &device.kind,
                    self_device_id,
                    &computers,
                );
                let from_id = if let Some(comp_id) = matched_computer {
                    if let Some(end) = ends.iter_mut().find(|e| e.id == comp_id) {
                        end.online |= device.online;
                    }
                    comp_id
                } else {
                    upsert_device_end(
                        &mut ends,
                        DeviceEndSpec {
                            device_id: &device.id,
                            name: &device.name,
                            kind: &device.kind,
                            platform: device.platform.as_deref().unwrap_or(""),
                            online: device.online,
                            last_connected_at: device.last_connected_at,
                            host_id: Some(host.id.clone()),
                        },
                    )
                };
                if let Some(sess) = sessions.get(device.id.as_str()) {
                    push_session_link(
                        &mut links,
                        &mut relays,
                        SessionLinkSpec {
                            from_id,
                            to_id: &host_end_id,
                            device: &sess.device,
                            via: &sess.via,
                            relay: sess.relay.as_deref(),
                            address: sess.address.as_deref(),
                            rtt: sess.rtt,
                            since: sess.since,
                            bytes_in: sess.bytes_in,
                            bytes_out: sess.bytes_out,
                            standby: sess.standby.as_ref(),
                        },
                    );
                }
            }
        }
    }

    // 3. Add outbound links from this computer to online added hosts (unless already reported).
    if let Some(h_snap) = hosts {
        for host in &h_snap.hosts {
            if !host.online || host.stop_reason == Some(StopReason::OtherAccount) {
                continue;
            }
            let to_id = format!("computer:{}", host.id);
            if links.iter().any(|l| l.from == local_id && l.to == to_id) {
                continue;
            }
            if let Some(wire) = &host.link {
                let path = PathKind::from_via(&wire.via);
                let relay_id = wire.relay_name.as_deref().and_then(|name| {
                    let pool = wire
                        .relay_pool
                        .as_deref()
                        .map(RelayPool::parse)
                        .or_else(|| relay_pool_of_via(&wire.via))?;
                    Some(ensure_relay(
                        &mut relays,
                        pool,
                        name,
                        wire.rtt,
                        RelayState::Connected,
                        None,
                    ))
                });
                let standby = wire.standby_via.as_deref().map(|via| {
                    let st_path = PathKind::from_via(via);
                    let st_relay_id = wire.standby_relay_name.as_deref().and_then(|r| {
                        let pool = relay_pool_of_via(via)?;
                        Some(ensure_relay(
                            &mut relays,
                            pool,
                            r,
                            None,
                            RelayState::Standby,
                            None,
                        ))
                    });
                    TopoStandby {
                        via: via.to_owned(),
                        path: st_path,
                        relay_id: st_relay_id,
                        relay_name: wire.standby_relay_name.clone(),
                    }
                });
                let signal_relay_id = if wire.via == "p2p" {
                    standby.as_ref().and_then(|s| s.relay_id.clone())
                } else {
                    None
                };
                links.push(TopoLink {
                    id: format!("{local_id}>{to_id}"),
                    from: local_id.clone(),
                    to: to_id,
                    via: wire.via.clone(),
                    path,
                    relay_id,
                    relay_name: wire.relay_name.clone(),
                    rtt: wire.rtt,
                    rtt_scope: if wire.rtt_scope.as_deref() == Some("relay") {
                        RttScope::Relay
                    } else {
                        RttScope::End
                    },
                    since: host.last_online_at,
                    bytes_in: None,
                    bytes_out: None,
                    address: wire.address.clone(),
                    standby,
                    signal_relay_id,
                    signal_relay_name: wire.signal_relay_name.clone(),
                    device_id: None,
                });
            } else {
                let via = host
                    .via
                    .clone()
                    .unwrap_or_else(|| if host.is_ssh { "ssh" } else { "direct" }.to_owned());
                let path = PathKind::from_via(&via);
                links.push(TopoLink {
                    id: format!("{local_id}>{to_id}"),
                    from: local_id.clone(),
                    to: to_id,
                    via,
                    path,
                    relay_id: None,
                    relay_name: None,
                    rtt: None,
                    rtt_scope: RttScope::End,
                    since: host.last_online_at,
                    bytes_in: None,
                    bytes_out: None,
                    address: None,
                    standby: None,
                    signal_relay_id: None,
                    signal_relay_name: None,
                    device_id: None,
                });
            }
        }

        // 4. Add account-discovered available computers not already present.
        if let Some(relay_disc) = &h_snap.relay
            && relay_disc.enabled
        {
            for cand in &relay_disc.candidates {
                let exists = ends.iter().any(|e| {
                    (e.kind == EndKind::Computer || e.kind_or_platform == "desktop")
                        && same_name(&e.name, &cand.name)
                });
                if exists {
                    continue;
                }
                ends.push(TopoEnd {
                    id: format!("account:{}", cand.id),
                    kind: EndKind::Computer,
                    name: cand.name.clone(),
                    kind_or_platform: cand.platform.clone(),
                    system: None,
                    online: true,
                    last_seen: None,
                    is_self: false,
                    host_id: None,
                    device_id: None,
                    paired_with: Vec::new(),
                    report: None,
                    candidate_id: Some(cand.id.clone()),
                    account: Some(AccountState::Available),
                    disconnected: false,
                });
            }
        }
    }

    Topology {
        center: match scope {
            Scope::Local => Some(local_id),
            Scope::Fleet => None,
        },
        ends,
        relays: relays.into_values().collect(),
        links,
        remote_on,
    }
}

pub(crate) fn relay_pool_of_via(via: &str) -> Option<RelayPool> {
    match via {
        "own-relay" | "own" => Some(RelayPool::Own),
        "official-relay" | "official" => Some(RelayPool::Official),
        "community-relay" | "community" => Some(RelayPool::Community),
        "main-relay" | "main" => Some(RelayPool::Main),
        _ => None,
    }
}

pub(crate) fn remote_desktop_allowed(via: &str) -> bool {
    via != "community-relay" && via != "main-relay"
}

pub(crate) fn pool_nodes(topology: &Topology, include_standby: bool) -> Vec<PoolNode> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut standby_wanted: HashSet<&str> = HashSet::new();
    for link in &topology.links {
        if let Some(relay_id) = link.relay_id.as_deref() {
            *counts.entry(relay_id).or_default() += 1;
        }
        if include_standby {
            if let Some(st_id) = link.standby.as_ref().and_then(|s| s.relay_id.as_deref()) {
                standby_wanted.insert(st_id);
            }
            if let Some(sig_id) = link.signal_relay_id.as_deref() {
                standby_wanted.insert(sig_id);
            }
        }
    }
    let mut out = Vec::new();
    for &pool in POOL_BAND_ORDER {
        let all: Vec<&TopoRelay> = topology.relays.iter().filter(|r| r.pool == pool).collect();
        let mut used: Vec<TopoRelay> = all
            .iter()
            .copied()
            .filter(|r| counts.get(r.id.as_str()).copied().unwrap_or(0) > 0)
            .cloned()
            .collect();
        used.sort_by(|a, b| {
            let down_a = usize::from(a.state == RelayState::Down);
            let down_b = usize::from(b.state == RelayState::Down);
            let cnt_a = counts.get(a.id.as_str()).copied().unwrap_or(0);
            let cnt_b = counts.get(b.id.as_str()).copied().unwrap_or(0);
            down_b
                .cmp(&down_a)
                .then_with(|| cnt_b.cmp(&cnt_a))
                .then_with(|| a.name.cmp(&b.name))
        });
        let idle = used.is_empty();
        let relays = if idle {
            let mut st: Vec<TopoRelay> = all
                .into_iter()
                .filter(|r| standby_wanted.contains(r.id.as_str()))
                .cloned()
                .collect();
            st.sort_by(|a, b| a.name.cmp(&b.name));
            st
        } else {
            used
        };
        if !relays.is_empty() {
            out.push(PoolNode {
                id: pool.node_id(),
                pool,
                relays,
                idle,
            });
        }
    }
    out
}

pub(crate) fn disconnect_plan(topology: &Topology, end: &TopoEnd) -> Option<DisconnectPlan> {
    let here = topology.self_id()?;
    let out_links: Vec<&TopoLink> = topology.links.iter().filter(|l| l.from == end.id).collect();
    if end.is_self {
        return (!out_links.is_empty()).then_some(DisconnectPlan::IsSelf);
    }
    let device_id = out_links
        .iter()
        .find(|l| l.to == here)
        .and_then(|l| l.device_id.clone());
    let added = topology
        .links
        .iter()
        .any(|l| l.from == here && l.to == end.id);
    let host_id = added.then(|| end.host_id.clone()).flatten();
    if device_id.is_some() || host_id.is_some() {
        return Some(DisconnectPlan::Drop { device_id, host_id });
    }
    let other = out_links.first()?;
    let at_name = topology
        .end(&other.to)
        .map(|e| e.name.clone())
        .unwrap_or_default();
    Some(DisconnectPlan::Elsewhere { at_name })
}

pub(crate) fn link_direction(topology: &Topology, link: &TopoLink) -> LinkDirection {
    if topology
        .links
        .iter()
        .any(|other| other.from == link.to && other.to == link.from)
    {
        return LinkDirection::Both;
    }
    match topology.end(&link.to) {
        Some(to) if to.is_self => LinkDirection::Here,
        Some(to) => LinkDirection::There(to.name.clone()),
        None => LinkDirection::Here,
    }
}

pub(crate) fn failover_order(topology: &Topology, link: &TopoLink) -> Vec<PathKind> {
    if link.via == "ssh" {
        return vec![PathKind::Ssh];
    }
    let pools: HashSet<RelayPool> = topology.relays.iter().map(|r| r.pool).collect();
    let mut order = vec![PathKind::Direct, PathKind::P2p];
    for pool in [
        RelayPool::Own,
        RelayPool::Official,
        RelayPool::Community,
        RelayPool::Main,
    ] {
        if pools.contains(&pool) || link.path == pool.path_kind() {
            order.push(pool.path_kind());
        }
    }
    order
}

pub(crate) fn path_change(previous: &Topology, current: &Topology) -> Option<PathChange> {
    if previous.center != current.center {
        return None;
    }
    let mut change = None;
    for relay in &current.relays {
        let was = previous.relays.iter().find(|r| r.id == relay.id);
        if relay.state == RelayState::Down && was.is_some_and(|w| w.state != RelayState::Down) {
            change = Some(PathChange::RelayDown {
                relay_name: relay.name.clone(),
            });
        }
    }
    for link in &current.links {
        let Some(was) = previous.links.iter().find(|l| l.id == link.id) else {
            continue;
        };
        if was.via == link.via && was.relay_id == link.relay_id {
            continue;
        }
        let from_relay = was
            .relay_id
            .as_deref()
            .and_then(|id| current.relay(id).or_else(|| previous.relay(id)));
        let to_relay_name = link
            .relay_id
            .as_deref()
            .and_then(|id| current.relay(id))
            .map(|r| r.name.clone())
            .or_else(|| link.relay_name.clone());
        let end_name = current
            .end(&link.from)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        change = Some(PathChange::LinkMoved {
            end_name,
            path: link.path,
            via: link.via.clone(),
            from_relay_down: from_relay.is_some_and(|r| r.state == RelayState::Down),
            from_relay_name: from_relay
                .map(|r| r.name.clone())
                .or_else(|| was.relay_name.clone()),
            to_relay_name,
        });
    }
    change
}

pub(crate) fn via_name(t: Theme, via: &str) -> &'static str {
    match via {
        "lan-direct" | "lan" => t.setting("remote.topology.path.lan"),
        "direct" => t.setting("remote.topology.path.vpn"),
        "p2p" => t.setting("remote.topology.path.p2p"),
        "ssh" => t.setting("remote.topology.path.ssh"),
        "own-relay" | "own" => t.setting("remote.topology.path.own"),
        "official-relay" | "official" => t.setting("remote.topology.path.official"),
        "community-relay" | "community" => t.setting("remote.topology.path.community"),
        "main-relay" | "main" => t.setting("remote.topology.path.main"),
        _ => t.setting("remote.topology.path.direct"),
    }
}

pub(crate) fn via_short(t: Theme, via: &str) -> &'static str {
    match via {
        "lan-direct" | "lan" => t.setting("remote.topology.short.lan"),
        "direct" => t.setting("remote.topology.short.vpn"),
        "p2p" => t.setting("remote.topology.short.p2p"),
        "ssh" => t.setting("remote.topology.short.ssh"),
        "own-relay" | "own" => t.setting("remote.topology.short.own"),
        "official-relay" | "official" => t.setting("remote.topology.short.official"),
        "community-relay" | "community" => t.setting("remote.topology.short.community"),
        "main-relay" | "main" => t.setting("remote.topology.short.main"),
        _ => t.setting("remote.topology.short.direct"),
    }
}

pub(crate) fn how_text(t: Theme, link: &TopoLink) -> &'static str {
    match link.via.as_str() {
        "lan-direct" | "lan" => t.setting("remote.topology.how.lan"),
        "direct" => t.setting("remote.topology.how.vpn"),
        "p2p" => t.setting("remote.topology.how.p2p"),
        "ssh" => t.setting("remote.topology.how.ssh"),
        "own-relay" | "own" => t.setting("remote.topology.how.own"),
        "official-relay" | "official" => t.setting("remote.topology.how.official"),
        "community-relay" | "community" => t.setting("remote.topology.how.community"),
        "main-relay" | "main" => t.setting("remote.topology.how.main"),
        _ => t.setting("remote.topology.how.vpn"),
    }
}

pub(crate) fn rtt_text(t: Theme, link: &TopoLink) -> Option<String> {
    let ms = link.rtt?;
    let key = match link.rtt_scope {
        RttScope::Relay => "remote.topology.relayMs",
        RttScope::End => "remote.topology.ms",
    };
    Some(t.setting(key).replace("{{ms}}", &ms.to_string()))
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut idx = 0;
    while value >= 1024.0 && idx < units.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if value >= 100.0 {
        format!("{} {}", value.round() as u64, units[idx])
    } else {
        format!("{value:.1} {}", units[idx])
    }
}

pub(crate) fn format_since(t: Theme, since: Option<i64>, now_ms: i64) -> Option<String> {
    let since = since.filter(|&s| s > 0 && s <= now_ms)?;
    let minutes = (now_ms - since) / 60_000;
    if minutes < 1 {
        return Some(t.setting("remote.topology.since.now").to_owned());
    }
    if minutes < 60 {
        let key = if !t.zh && minutes == 1 {
            "remote.topology.since.minutes_one"
        } else {
            "remote.topology.since.minutes_other"
        };
        return Some(t.setting(key).replace("{{count}}", &minutes.to_string()));
    }
    let hours = minutes / 60;
    if hours < 24 {
        return Some(
            t.setting("remote.topology.since.hours")
                .replace("{{hours}}", &hours.to_string())
                .replace("{{minutes}}", &(minutes % 60).to_string()),
        );
    }
    let days = hours / 24;
    let key = if !t.zh && days == 1 {
        "remote.topology.since.days_one"
    } else {
        "remote.topology.since.days_other"
    };
    Some(t.setting(key).replace("{{count}}", &days.to_string()))
}

pub(crate) fn relay_state_text(t: Theme, relay: &TopoRelay) -> String {
    if relay.state == RelayState::Down || relay.rtt.is_none() {
        relay.state.label(t).to_owned()
    } else {
        t.setting("remote.topology.ms")
            .replace("{{ms}}", &relay.rtt.unwrap_or(0).to_string())
    }
}

pub(crate) fn pool_relays_text(t: Theme, relays: &[TopoRelay]) -> String {
    let Some(first) = relays.first() else {
        return String::new();
    };
    if relays.len() == 1 || first.state == RelayState::Down {
        return format!("{} · {}", first.name, relay_state_text(t, first));
    }
    if relays.len() == 2 {
        return t
            .setting("remote.topology.twoRelays")
            .replace("{{first}}", &first.name)
            .replace("{{second}}", &relays[1].name);
    }
    let rest = relays.len() - 1;
    let key = if !t.zh && rest == 1 {
        "remote.topology.relaysAndMore_one"
    } else {
        "remote.topology.relaysAndMore_other"
    };
    t.setting(key)
        .replace("{{name}}", &first.name)
        .replace("{{count}}", &rest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_local_topology_with_bidirectional_merge_disconnect_plan_and_path_change() {
        let incoming: incoming::Snapshot = serde_json::from_value(json!({
            "revision": 2,
            "enabled": true,
            "name": "My Mac",
            "state": "listening",
            "relay": {
                "pools": [
                    {
                        "slot": "official",
                        "enabled": true,
                        "state": "connected",
                        "connected": 1,
                        "rtt": 18,
                        "nodes": [{ "name": "Hangzhou 1", "state": "connected", "rtt": 18 }]
                    }
                ],
                "discoverable": true,
                "listed": true,
                "measuring": false
            },
            "devices": [
                { "id": "dev-phone", "name": "iPhone", "platform": "iOS 26", "kind": "ios", "online": true },
                { "id": "dev-studio", "name": "Studio", "platform": "macOS", "kind": "desktop", "online": true }
            ],
            "sessions": [
                {
                    "device": "dev-phone",
                    "via": "official-relay",
                    "relay": "Hangzhou 1",
                    "rtt": 22,
                    "since": 1700000000000_i64,
                    "bytesIn": 2048,
                    "bytesOut": 4096
                },
                {
                    "device": "dev-studio",
                    "via": "lan-direct",
                    "address": "192.168.1.9",
                    "rtt": 3,
                    "since": 1700000000000_i64,
                    "bytesIn": 512,
                    "bytesOut": 1024
                }
            ]
        }))
        .unwrap();

        let hosts: hosts_live::Snapshot = serde_json::from_value(json!({
            "revision": 3,
            "hosts": [
                {
                    "id": "host-studio",
                    "name": "Studio",
                    "platform": "darwin",
                    "online": true,
                    "state": "online",
                    "version": "0.1.99",
                    "via": "lan-direct",
                    "isSsh": false,
                    "link": {
                        "via": "lan-direct",
                        "path": "direct",
                        "rtt": 4,
                        "rttScope": "end",
                        "address": "192.168.1.9"
                    }
                }
            ],
            "relay": {
                "state": "ready",
                "enabled": true,
                "candidates": [
                    { "id": "cand-1", "name": "Lab Linux", "platform": "linux" }
                ]
            }
        }))
        .unwrap();

        let topo = build_topology(
            Some(&incoming),
            Some(&hosts),
            Scope::Local,
            "Fallback",
            "darwin",
        );
        assert_eq!(topo.center.as_deref(), Some("computer:local"));
        // Local + Studio (merged bidirectional) + iPhone + Lab Linux account candidate = 4 ends.
        assert_eq!(topo.ends.len(), 4);
        let studio = topo.end("computer:host-studio").unwrap();
        assert_eq!(studio.device_id.as_deref(), Some("dev-studio"));
        assert_eq!(
            disconnect_plan(&topo, studio),
            Some(DisconnectPlan::Drop {
                device_id: Some("dev-studio".into()),
                host_id: Some("host-studio".into()),
            })
        );
        let studio_link = topo
            .links
            .iter()
            .find(|l| l.from == "computer:local" && l.to == "computer:host-studio")
            .unwrap();
        assert_eq!(link_direction(&topo, studio_link), LinkDirection::Both);

        let pools = pool_nodes(&topo, false);
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].pool, RelayPool::Official);
        assert!(!remote_desktop_allowed("community-relay"));
        assert!(remote_desktop_allowed("official-relay"));
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");

        // Path change detection: phone moves from official-relay to lan-direct.
        let mut next = topo.clone();
        next.links[0].via = "lan-direct".into();
        next.links[0].path = PathKind::Direct;
        next.links[0].relay_id = None;
        next.links[0].relay_name = None;
        let moved = path_change(&topo, &next).unwrap();
        assert!(matches!(
            moved,
            PathChange::LinkMoved {
                path: PathKind::Direct,
                ..
            }
        ));
    }

    #[test]
    fn builds_fleet_topology_from_remote_statuses_with_report_and_paired_with() {
        let incoming: incoming::Snapshot = serde_json::from_value(json!({
            "revision": 2,
            "enabled": true,
            "name": "My Mac",
            "state": "listening",
            "relay": { "pools": [], "discoverable": false, "listed": false, "measuring": false },
            "devices": [
                {
                    "id": "dev-phone",
                    "name": "iPhone",
                    "platform": "iOS 26",
                    "kind": "ios",
                    "online": false,
                    "lastConnectedAt": 50
                }
            ],
            "sessions": []
        }))
        .unwrap();

        let hosts: hosts_live::Snapshot = serde_json::from_value(json!({
            "revision": 5,
            "selfDeviceId": "self-client",
            "hosts": [
                {
                    "id": "mini",
                    "name": "Mac mini",
                    "platform": "darwin",
                    "online": true,
                    "state": "online",
                    "version": "0.1.99",
                    "isSsh": false,
                    "link": {
                        "via": "official-relay",
                        "path": "official",
                        "rtt": 25,
                        "rttScope": "relay",
                        "relayName": "Hangzhou 1",
                        "relayPool": "official"
                    },
                    "fleetStatus": {
                        "report": "ok",
                        "devices": [
                            {
                                "id": "dev-phone",
                                "name": "iPhone",
                                "kind": "ios",
                                "platform": "iOS 26",
                                "online": true,
                                "lastConnectedAt": 90
                            },
                            {
                                "id": "dev-tablet",
                                "name": "iPad",
                                "kind": "ios",
                                "platform": "iPadOS 26",
                                "online": true,
                                "lastConnectedAt": 80
                            },
                            {
                                "id": "self-client",
                                "name": "Old Mac Name",
                                "kind": "desktop",
                                "platform": "macOS",
                                "online": true,
                                "lastConnectedAt": 95
                            }
                        ],
                        "sessions": [
                            {
                                "device": "dev-tablet",
                                "via": "official-relay",
                                "relay": "Hangzhou 1",
                                "rtt": 24,
                                "since": 1700000000000_i64,
                                "bytesIn": 100,
                                "bytesOut": 200
                            },
                            {
                                "device": "self-client",
                                "via": "official-relay",
                                "relay": "Hangzhou 1",
                                "rtt": 21,
                                "since": 1700000000000_i64,
                                "bytesIn": 500,
                                "bytesOut": 700
                            }
                        ],
                        "relays": [
                            { "pool": "official", "name": "Hangzhou 1", "rtt": 18, "state": "connected" }
                        ]
                    }
                },
                {
                    "id": "old-box",
                    "name": "Old Linux",
                    "platform": "linux",
                    "online": true,
                    "state": "online",
                    "version": "0.1.80",
                    "isSsh": false,
                    "link": {
                        "via": "own-relay",
                        "path": "own",
                        "rtt": 12,
                        "rttScope": "end",
                        "relayName": "Home Relay",
                        "relayPool": "own"
                    },
                    "fleetStatus": {
                        "report": "old",
                        "devices": [],
                        "sessions": [],
                        "relays": []
                    }
                },
                {
                    "id": "gone-box",
                    "name": "Offline Box",
                    "platform": "linux",
                    "online": false,
                    "state": "offline",
                    "version": "0.1.99",
                    "isSsh": false
                }
            ]
        }))
        .unwrap();

        // Fleet scope merges remote host reports, deduplicates self link, and sets report states.
        let fleet = build_topology(
            Some(&incoming),
            Some(&hosts),
            Scope::Fleet,
            "Fallback",
            "darwin",
        );
        assert!(fleet.center.is_none());
        assert_eq!(
            fleet.end("computer:mini").and_then(|e| e.report),
            Some(FleetReport::Ok)
        );
        assert_eq!(
            fleet.end("computer:old-box").and_then(|e| e.report),
            Some(FleetReport::Old)
        );
        assert_eq!(
            fleet.end("computer:gone-box").and_then(|e| e.report),
            Some(FleetReport::Offline)
        );

        // Phone is paired with both local (first) and mini, with max last_seen and online merged.
        let phone = fleet.end("device:dev-phone").unwrap();
        assert_eq!(phone.paired_with, vec![None, Some("mini".to_owned())]);
        assert!(phone.online);
        assert_eq!(phone.last_seen, Some(90));

        // Tablet is paired only with mini -> disconnect plan reports Elsewhere.
        let tablet = fleet.end("device:dev-tablet").unwrap();
        assert_eq!(tablet.paired_with, vec![Some("mini".to_owned())]);
        assert_eq!(
            disconnect_plan(&fleet, tablet),
            Some(DisconnectPlan::Elsewhere {
                at_name: "Mac mini".to_owned(),
            })
        );

        // Host-reported link for self-client replaces client-side link without duplication.
        let to_mini: Vec<&TopoLink> = fleet
            .links
            .iter()
            .filter(|l| l.from == "computer:local" && l.to == "computer:mini")
            .collect();
        assert_eq!(to_mini.len(), 1);
        assert_eq!(to_mini[0].rtt, Some(21));
        assert_eq!(to_mini[0].bytes_in, Some(500));

        // Old host still falls back to client link.
        let to_old = fleet
            .links
            .iter()
            .find(|l| l.from == "computer:local" && l.to == "computer:old-box")
            .unwrap();
        assert_eq!(to_old.via, "own-relay");

        // Local scope must NOT include remote fleet_status devices or sessions.
        let local = build_topology(
            Some(&incoming),
            Some(&hosts),
            Scope::Local,
            "Fallback",
            "darwin",
        );
        assert!(local.end("device:dev-tablet").is_none());
        assert_eq!(local.end("computer:mini").and_then(|e| e.report), None);
    }
}
