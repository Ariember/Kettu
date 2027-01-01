//! Cloud routes belong to one enabled hosting session and one signed-in account.
//! Replacing the run fences off late grant replies, status and accepted sockets.

mod control;
mod grant;
mod session;
#[cfg(test)]
mod tests;

use super::settings::EffectiveSettings;
use super::store::peek_account_id;
use grant::Region;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

pub(super) type Socket = control::Socket;

#[derive(PartialEq, Eq)]
struct Config {
    profile: PathBuf,
    account: Option<String>,
    cloud: bool,
    community: bool,
    official: bool,
    raw: Value,
}

struct Preferences {
    priority: bool,
    order: Vec<String>,
    language: String,
}

impl Config {
    fn from_settings(profile: &Path, settings: &EffectiveSettings) -> Option<Self> {
        let remote = &settings.remote;
        if !remote.enabled || !(remote.community_relay || remote.official_relay) {
            return None;
        }
        let raw = &settings.raw_map;
        Some(Self {
            profile: profile.into(),
            account: settings.cloud.then(|| peek_account_id(profile)).flatten(),
            cloud: settings.cloud,
            community: remote.community_relay,
            official: remote.official_relay,
            raw: json!({
                "cloud": {"enabled":settings.cloud},
                "networkProxy":raw.get("networkProxy"), "proxy":raw.get("proxy")
            }),
        })
    }
}

#[derive(Clone)]
pub(super) struct Route {
    pub(super) id: String,
    pub(super) bytes: [u8; 16],
    pub(super) urls: Vec<String>,
    pub(super) groups: Vec<&'static str>,
    pub(super) priority: bool,
}

impl Route {
    pub(super) fn welcome(&self) -> Value {
        let mode = if self.priority { "priority" } else { "auto" };
        json!({"id":self.id,"urls":self.urls,"groups":self.groups,
            "policy":{"mode":mode,"order":self.groups}})
    }
}

struct Node {
    region: Region,
    state: &'static str,
    rtt: Option<u64>,
    measuring: bool,
}

impl Node {
    fn connecting(region: Region) -> Self {
        Self {
            region,
            state: "connecting",
            rtt: None,
            measuring: false,
        }
    }
}

#[derive(Default)]
struct Status {
    issue: Option<&'static str>,
    identity: Option<(String, [u8; 16])>,
    nodes: Vec<Node>,
    expires_at: u64,
    listed: bool,
    official: bool,
}

impl Status {
    fn route(&self, config: &Preferences) -> Option<Route> {
        let (id, bytes) = self.identity.as_ref()?;
        if self.expires_at <= super::fs_safe::now_unix_ms() as u64 {
            return None;
        }
        let mut urls = Vec::new();
        let mut groups = Vec::new();
        for slot in &config.order {
            for node in &self.nodes {
                if node.region.slot == slot && node.state == "connected" {
                    if !groups.contains(&node.region.slot) {
                        groups.push(node.region.slot);
                    }
                    // Peers must obtain IP addresses and their pins from a signed list.
                    if node.region.pin.is_none() {
                        urls.push(node.region.origin.clone());
                    }
                }
            }
        }
        if groups.is_empty() {
            return None;
        }
        if groups.contains(&"community") && !urls.iter().any(|url| url == grant::MAIN) {
            urls.insert(0, grant::MAIN.into());
        }
        Some(Route {
            id: id.clone(),
            bytes: *bytes,
            urls,
            groups,
            priority: config.priority,
        })
    }

    fn project(&self, relay: &mut Value) {
        let Some(pools) = relay["pools"].as_array_mut() else {
            return;
        };
        let mut issue = self.issue;
        for pool in pools {
            let Some(slot @ ("community" | "official")) = pool["slot"].as_str() else {
                continue;
            };
            if pool["enabled"] != true {
                continue;
            }
            let nodes: Vec<_> = self
                .nodes
                .iter()
                .filter(|n| n.region.slot == slot)
                .collect();
            let connected = nodes.iter().filter(|n| n.state == "connected").count();
            let state = if connected > 0 {
                "connected"
            } else if let Some(node) = nodes.first() {
                if issue.is_none() && matches!(node.state, "retrying" | "conflict" | "refused") {
                    issue = Some(node.state);
                }
                node.state
            } else if self.identity.is_none() {
                if self.issue.is_some() {
                    "unavailable"
                } else {
                    "connecting"
                }
            } else if slot == "official" && !self.official {
                "upgrade"
            } else if !self.listed {
                "awaiting_regions"
            } else {
                "no_regions"
            };
            pool["state"] = json!(state);
            pool["connected"] = json!(connected);
            pool["rtt"] = json!(nodes.iter().filter_map(|n| n.rtt).min());
            pool["nodes"] = Value::Array(
                nodes
                    .into_iter()
                    .map(|n| json!({"name":n.region.name,"state":n.state,"rtt":n.rtt}))
                    .collect(),
            );
        }
        relay["measuring"] = json!(self.nodes.iter().any(|n| n.measuring));
        if let Some(issue) = issue {
            relay["issue"] = json!(issue);
        }
    }
}

struct Run {
    config: Config,
    preferences: Mutex<Preferences>,
    status: Mutex<Status>,
    changed: AtomicBool,
    measure: watch::Sender<u64>,
    retry: watch::Sender<u64>,
}

impl Run {
    fn new(config: Config, preferences: Preferences) -> Self {
        let issue = if !config.cloud {
            Some("cloud_disabled")
        } else if config.account.is_none() {
            Some("signed_out")
        } else {
            None
        };
        Self {
            config,
            preferences: Mutex::new(preferences),
            status: Mutex::new(Status {
                issue,
                ..Default::default()
            }),
            changed: AtomicBool::new(true),
            measure: watch::channel(0).0,
            retry: watch::channel(0).0,
        }
    }

    fn preferences(&self) -> MutexGuard<'_, Preferences> {
        self.preferences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn status(&self) -> MutexGuard<'_, Status> {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status());
        self.changed.store(true, Ordering::Release);
    }
}

pub(super) struct Relays(watch::Sender<Option<Arc<Run>>>);

impl Relays {
    pub(super) fn new() -> Self {
        Self(watch::channel(None).0)
    }

    pub(super) fn configure(&self, profile: &Path, settings: &EffectiveSettings) {
        let config = Config::from_settings(profile, settings);
        let preferences = Preferences {
            priority: settings.remote.relay_mode == "priority",
            order: settings.remote.relay_order.clone(),
            language: settings
                .raw_map
                .get("general")
                .and_then(|v| v["language"].as_str())
                .unwrap_or("en")
                .into(),
        };
        self.0.send_if_modified(|current| {
            if current.as_ref().map(|r| &r.config) == config.as_ref() {
                if let Some(run) = current {
                    *run.preferences() = preferences;
                }
                return false;
            }
            *current = config.map(|cfg| Arc::new(Run::new(cfg, preferences)));
            true
        });
    }

    pub(super) fn stop(&self) {
        self.0.send_replace(None);
    }

    pub(super) fn changed(&self) -> bool {
        self.0
            .borrow()
            .as_ref()
            .is_some_and(|r| r.changed.swap(false, Ordering::AcqRel))
    }

    pub(super) fn route(&self) -> Option<Route> {
        let current = self.0.borrow();
        let run = current.as_ref()?;
        run.status().route(&run.preferences())
    }

    pub(super) fn project(&self, relay: &mut Value) {
        if let Some(run) = self.0.borrow().as_ref() {
            run.status().project(relay);
        }
    }

    pub(super) fn probe(&self, measure: bool) -> Result<(), &'static str> {
        let current = self.0.borrow();
        let run = current.as_ref().ok_or("relay_unavailable")?;
        if measure {
            let mut status = run.status();
            if !status.nodes.iter().any(|n| n.state == "connected") {
                return Err("relay_unavailable");
            }
            for node in &mut status.nodes {
                node.measuring = node.state == "connected";
            }
            run.measure.send_modify(|n| *n = n.wrapping_add(1));
        } else if run.config.account.is_some() {
            run.retry.send_modify(|n| *n = n.wrapping_add(1));
        }
        Ok(())
    }

    pub(super) async fn serve(&self, host: Arc<super::direct::Host>) {
        let mut changes = self.0.subscribe();
        let mut serial = 0;
        loop {
            let current = changes.borrow_and_update().clone();
            let Some(run) = current.filter(|r| r.config.account.is_some()) else {
                if changes.changed().await.is_err() {
                    return;
                }
                continue;
            };
            tokio::select! {
                biased;
                _ = changes.changed() => {}
                _ = session::maintain(host.clone(), run, &mut serial) => return,
            }
        }
    }
}
