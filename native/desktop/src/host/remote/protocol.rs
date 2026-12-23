//! Pure protocol, validation, whitelist and generation-checked routing state
//! for remote host workspace windows. Kept free of GPUI platform calls so
//! unit tests can verify every invariant deterministically.
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const MAX_HOST_ID_CHARS: usize = 128;
const MAX_LABEL_CHARS: usize = 64;

pub(crate) fn validate_host_id(id: &str) -> Result<&str, &'static str> {
    if id.is_empty()
        || id.chars().count() > MAX_HOST_ID_CHARS
        || id.trim() != id
        || id.contains('*')
        || id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_bidi_control(c))
    {
        return Err("invalid_request");
    }
    Ok(id)
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

pub(crate) fn sanitize_host_label(name: &str, host_id: &str) -> String {
    let cleaned: String = name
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
    let source = if collapsed.is_empty() {
        host_id
    } else {
        collapsed.as_str()
    };
    source.chars().take(MAX_LABEL_CHARS).collect()
}

pub(crate) fn format_window_title(name: &str, host_id: &str, zh: bool) -> String {
    let label = sanitize_host_label(name, host_id);
    if zh {
        format!("{label} · 远端 · Kettu")
    } else {
        format!("{label} · Remote · Kettu")
    }
}

pub(crate) fn format_sidebar_host_name(name: &str, host_id: &str, zh: bool) -> String {
    let label = sanitize_host_label(name, host_id);
    if zh {
        format!("{label} (远端)")
    } else {
        format!("{label} (Remote)")
    }
}

pub(crate) fn is_allowed_remote_service(service: &str) -> bool {
    matches!(
        service,
        "options"
            | "sessions"
            | "insights"
            | "computer"
            | "projects"
            | "files"
            | "git"
            | "review"
            | "search"
            | "terminal"
            | "usage"
            | "inbox"
            | "artifacts"
            | "routines"
            | "market"
            | "bots"
            | "workflows"
            | "tasks"
            | "roles"
            | "memory"
            | "migration"
            | "providers"
            | "providerBridge"
            | "access"
            | "worktrees"
            | "recovery"
            | "handoff"
            | "turnundo"
            | "sideagents"
            | "admin"
            | "commands"
            | "rewind"
            | "queueundo"
            | "board"
    )
}

/// Background local-only services automatically triggered by shared Workbench
/// hooks (Catalog, render, selection persistence). In a remote workspace window
/// these are dropped silently so they never touch local settings/credentials
/// and never spam error toasts.
pub(crate) fn is_silent_local_service(service: &str) -> bool {
    matches!(service, "settings" | "drafts" | "account" | "linkpreview")
}

pub(crate) fn remote_restricted_notice(service: &str, zh: bool) -> &'static str {
    match (service, zh) {
        ("terminal", true) => "远端终端当前不可用或未获对端授权。",
        ("terminal", false) => "Remote terminal is unavailable or not permitted by the host.",
        (_, true) => "远端主机窗口暂不支持此功能。",
        (_, false) => "This feature is unavailable in a remote host window.",
    }
}

pub(crate) fn remote_reason_static(reason: &str) -> &'static str {
    match reason {
        "host_start_failed" | "agent_unavailable" => "host_start_failed",
        "unsupported_version" => "unsupported_version",
        _ => "Agent host disconnected",
    }
}

pub(crate) fn remote_open_failure_notice(code: &str, zh: bool) -> &'static str {
    match (code, zh) {
        ("not_found" | "agent_unavailable", true) => "远端主机离线或暂不可用。",
        ("not_found" | "agent_unavailable", false) => "Remote host is offline or unavailable.",
        ("conflict", true) => "远端工作区状态已变更，请重试。",
        ("conflict", false) => "Remote workspace state changed. Please retry.",
        ("operation_restricted", true) => "当前连接不允许打开远端工作区。",
        ("operation_restricted", false) => "Opening a remote workspace is currently restricted.",
        (_, true) => "无法连接到远端主机。",
        (_, false) => "Could not connect to the remote host.",
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct RemoteHostMeta {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct HostLoadCpu {
    pub percent: f32,
    pub cores: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct HostLoadMemory {
    pub used: u64,
    pub total: u64,
    pub state: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct HostLoadDisk {
    pub name: String,
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostLoadIo {
    pub read_per_second: u64,
    pub write_per_second: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostLoadNetwork {
    pub receive_per_second: u64,
    pub send_per_second: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostLoadBattery {
    #[serde(default)]
    pub percent: Option<f32>,
    pub charging: bool,
    pub on_battery: bool,
    #[serde(default)]
    pub minutes_left: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostLoadPower {
    #[serde(default)]
    pub system_watts: Option<f32>,
    #[serde(default)]
    pub cpu_watts: Option<f32>,
    #[serde(default)]
    pub battery_watts: Option<f32>,
    #[serde(default)]
    pub battery_state: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct HostLoad {
    pub at: i64,
    pub cpu: HostLoadCpu,
    pub memory: HostLoadMemory,
    #[serde(default)]
    pub disk: Option<HostLoadDisk>,
    #[serde(default)]
    pub io: Option<HostLoadIo>,
    #[serde(default)]
    pub network: Option<HostLoadNetwork>,
    #[serde(default)]
    pub battery: Option<HostLoadBattery>,
    #[serde(default)]
    pub power: Option<HostLoadPower>,
    #[serde(default)]
    pub container: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub(super) enum RemoteReply {
    Open {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        generation: u64,
        #[serde(default)]
        host: Option<RemoteHostMeta>,
    },
    Send {
        ok: bool,
    },
    Close {},
    LoadWatch {
        load: HostLoad,
    },
    LoadUnwatch {},
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub(super) enum RemotePush {
    Frame {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        generation: u64,
        frame: Value,
    },
    Closed {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        generation: u64,
        reason: String,
    },
    Resync {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        generation: u64,
        reason: String,
    },
    Host {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        generation: u64,
        host: RemoteHostMeta,
    },
    HostLoad {
        #[serde(rename = "workspaceId")]
        workspace_id: String,
        generation: u64,
        load: HostLoad,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CloseTarget {
    pub workspace_id: String,
    pub generation: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum OpenOutcome {
    Ignored,
    OrphanOpen(CloseTarget),
    Opened {
        client_id: u64,
        host: Option<RemoteHostMeta>,
    },
    Failed {
        client_id: u64,
        generation: u64,
        code: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SendOutcome {
    Ignored,
    Accepted,
    Failed {
        client_id: u64,
        generation: u64,
        code: String,
    },
}

#[derive(Debug, PartialEq)]
pub(super) enum LoadWatchOutcome {
    Loaded { client_id: u64, load: HostLoad },
    Unsupported { client_id: u64 },
    Failed { client_id: u64, code: String },
}

#[derive(Debug)]
pub(super) struct SlotRecord {
    pub client_id: u64,
    pub host_id: String,
    pub name: String,
    pub generation: u64,
    pub open_token: Option<u32>,
    pub workspace_id: Option<String>,
    pub pending_sends: HashSet<u32>,
    pub pending_load_watches: HashSet<u32>,
    pub connected: bool,
}

#[derive(Default)]
pub(super) struct Registry {
    next_client_id: u64,
    last_generation_by_host: HashMap<String, u64>,
    slots: HashMap<u64, SlotRecord>,
}

impl Registry {
    pub(super) fn find_by_host(&self, host_id: &str) -> Option<u64> {
        self.slots
            .values()
            .find(|slot| slot.host_id == host_id)
            .map(|slot| slot.client_id)
    }

    pub(super) fn get(&self, client_id: u64) -> Option<&SlotRecord> {
        self.slots.get(&client_id)
    }

    fn next_generation(&mut self, host_id: &str) -> u64 {
        let entry = self
            .last_generation_by_host
            .entry(host_id.to_owned())
            .or_insert(0);
        *entry = entry.saturating_add(1).max(1);
        *entry
    }

    pub(super) fn allocate_slot(&mut self, host_id: String, name: String) -> (u64, u64) {
        self.next_client_id = self.next_client_id.saturating_add(1).max(1);
        let client_id = self.next_client_id;
        let generation = self.next_generation(&host_id);
        self.slots.insert(
            client_id,
            SlotRecord {
                client_id,
                host_id,
                name,
                generation,
                open_token: None,
                workspace_id: None,
                pending_sends: HashSet::new(),
                pending_load_watches: HashSet::new(),
                connected: false,
            },
        );
        (client_id, generation)
    }

    pub(super) fn begin_open(&mut self, client_id: u64, token: u32) {
        if let Some(slot) = self.slots.get_mut(&client_id) {
            slot.open_token = Some(token);
            slot.workspace_id = None;
            slot.pending_sends.clear();
            slot.pending_load_watches.clear();
            slot.connected = false;
        }
    }

    pub(super) fn prepare_reconnect(
        &mut self,
        client_id: u64,
    ) -> Option<(String, u64, Option<CloseTarget>)> {
        let host_id = self.slots.get(&client_id)?.host_id.clone();
        let next_gen = self.next_generation(&host_id);
        let slot = self.slots.get_mut(&client_id)?;
        let old = slot.workspace_id.take().map(|workspace_id| CloseTarget {
            workspace_id,
            generation: slot.generation,
        });
        slot.generation = next_gen;
        slot.open_token = None;
        slot.pending_sends.clear();
        slot.pending_load_watches.clear();
        slot.connected = false;
        Some((host_id, next_gen, old))
    }

    pub(super) fn confirm_open(
        &mut self,
        token: u32,
        reply: Result<RemoteReply, String>,
    ) -> OpenOutcome {
        let matched = self
            .slots
            .values()
            .find(|slot| slot.open_token == Some(token))
            .map(|slot| slot.client_id);
        let Some(client_id) = matched else {
            return match reply {
                Ok(RemoteReply::Open {
                    workspace_id,
                    generation,
                    ..
                }) if !workspace_id.is_empty() && generation > 0 => {
                    OpenOutcome::OrphanOpen(CloseTarget {
                        workspace_id,
                        generation,
                    })
                }
                _ => OpenOutcome::Ignored,
            };
        };
        let slot = self.slots.get_mut(&client_id).unwrap();
        slot.open_token = None;
        match reply {
            Ok(RemoteReply::Open {
                workspace_id,
                generation,
                host,
            }) if generation == slot.generation && !workspace_id.is_empty() => {
                slot.workspace_id = Some(workspace_id);
                slot.connected = true;
                if let Some(meta) = &host {
                    slot.name = sanitize_host_label(&meta.name, &slot.host_id);
                }
                OpenOutcome::Opened { client_id, host }
            }
            Ok(RemoteReply::Open {
                workspace_id,
                generation,
                ..
            }) if !workspace_id.is_empty() && generation > 0 => {
                OpenOutcome::OrphanOpen(CloseTarget {
                    workspace_id,
                    generation,
                })
            }
            Ok(_) => {
                slot.connected = false;
                OpenOutcome::Failed {
                    client_id,
                    generation: slot.generation,
                    code: "unsupported_version".into(),
                }
            }
            Err(code) => {
                slot.connected = false;
                OpenOutcome::Failed {
                    client_id,
                    generation: slot.generation,
                    code,
                }
            }
        }
    }

    pub(super) fn track_load_watch(&mut self, client_id: u64, generation: u64, token: u32) {
        if let Some(slot) = self.slots.get_mut(&client_id)
            && slot.connected
            && slot.generation == generation
        {
            slot.pending_load_watches.insert(token);
        }
    }

    pub(super) fn confirm_load_watch(
        &mut self,
        token: u32,
        reply: &Result<RemoteReply, String>,
    ) -> Option<LoadWatchOutcome> {
        let client_id = self
            .slots
            .values()
            .find(|slot| slot.pending_load_watches.contains(&token))
            .map(|slot| slot.client_id)?;
        let slot = self.slots.get_mut(&client_id)?;
        slot.pending_load_watches.remove(&token);
        if !slot.connected {
            return None;
        }
        match reply {
            Ok(RemoteReply::LoadWatch { load }) => Some(LoadWatchOutcome::Loaded {
                client_id,
                load: load.clone(),
            }),
            Err(code)
                if matches!(
                    code.as_str(),
                    "unsupported_op" | "unknown_method" | "unsupported_version"
                ) =>
            {
                Some(LoadWatchOutcome::Unsupported { client_id })
            }
            Err(code) => Some(LoadWatchOutcome::Failed {
                client_id,
                code: code.clone(),
            }),
            Ok(_) => Some(LoadWatchOutcome::Failed {
                client_id,
                code: "request_failed".into(),
            }),
        }
    }

    pub(super) fn track_send(
        &mut self,
        client_id: u64,
        generation: u64,
        token: u32,
    ) -> Option<String> {
        let slot = self.slots.get_mut(&client_id)?;
        if !slot.connected || slot.generation != generation {
            return None;
        }
        let workspace_id = slot.workspace_id.clone()?;
        slot.pending_sends.insert(token);
        Some(workspace_id)
    }

    pub(super) fn confirm_send(
        &mut self,
        token: u32,
        reply: Result<RemoteReply, String>,
    ) -> SendOutcome {
        let matched = self
            .slots
            .values()
            .find(|slot| slot.pending_sends.contains(&token))
            .map(|slot| slot.client_id);
        let Some(client_id) = matched else {
            return SendOutcome::Ignored;
        };
        let slot = self.slots.get_mut(&client_id).unwrap();
        slot.pending_sends.remove(&token);
        if !slot.connected {
            return SendOutcome::Ignored;
        }
        match reply {
            Ok(RemoteReply::Send { ok: true }) => SendOutcome::Accepted,
            Ok(_) => SendOutcome::Failed {
                client_id,
                generation: slot.generation,
                code: "request_failed".into(),
            },
            Err(code) => SendOutcome::Failed {
                client_id,
                generation: slot.generation,
                code,
            },
        }
    }

    pub(super) fn route_frame(&self, workspace_id: &str, generation: u64) -> Option<u64> {
        self.slots
            .values()
            .find(|slot| {
                slot.connected
                    && slot.generation == generation
                    && slot.workspace_id.as_deref() == Some(workspace_id)
            })
            .map(|slot| slot.client_id)
    }

    pub(super) fn apply_terminal_push(
        &mut self,
        workspace_id: &str,
        generation: u64,
    ) -> Option<u64> {
        let client_id = self.route_frame(workspace_id, generation)?;
        let slot = self.slots.get_mut(&client_id)?;
        slot.connected = false;
        slot.workspace_id = None;
        slot.open_token = None;
        slot.pending_sends.clear();
        slot.pending_load_watches.clear();
        Some(client_id)
    }

    pub(super) fn apply_host_update(
        &mut self,
        workspace_id: &str,
        generation: u64,
        meta: &RemoteHostMeta,
    ) -> Option<(u64, String, String)> {
        let client_id = self.route_frame(workspace_id, generation)?;
        let slot = self.slots.get_mut(&client_id)?;
        let label = sanitize_host_label(&meta.name, &slot.host_id);
        slot.name = label.clone();
        Some((client_id, slot.host_id.clone(), label))
    }

    pub(super) fn mark_disconnected(
        &mut self,
        client_id: u64,
        generation: u64,
    ) -> Option<CloseTarget> {
        let slot = self.slots.get_mut(&client_id)?;
        if slot.generation != generation {
            return None;
        }
        slot.connected = false;
        slot.open_token = None;
        slot.pending_sends.clear();
        slot.pending_load_watches.clear();
        slot.workspace_id.take().map(|workspace_id| CloseTarget {
            workspace_id,
            generation,
        })
    }

    pub(super) fn remove_slot(&mut self, client_id: u64) -> Option<CloseTarget> {
        let slot = self.slots.remove(&client_id)?;
        slot.workspace_id.map(|workspace_id| CloseTarget {
            workspace_id,
            generation: slot.generation,
        })
    }

    pub(super) fn disconnect_all(&mut self) -> Vec<u64> {
        let mut ids = Vec::with_capacity(self.slots.len());
        for slot in self.slots.values_mut() {
            slot.connected = false;
            slot.open_token = None;
            slot.workspace_id = None;
            slot.pending_sends.clear();
            slot.pending_load_watches.clear();
            ids.push(slot.client_id);
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_id_and_label_sanitization_strip_controls_and_bidi() {
        assert!(validate_host_id("host-abc_123").is_ok());
        for bad in ["", " host", "host ", "a b", "host*", "a\nb", "a\u{202E}b"] {
            assert!(validate_host_id(bad).is_err(), "expected {bad:?} to fail");
        }
        assert_eq!(
            format_window_title("Prod\u{202E}\nBox", "host-1", false),
            "Prod Box · Remote · Kettu"
        );
        assert_eq!(
            format_window_title("", "host-1", true),
            "host-1 · 远端 · Kettu"
        );
        assert_eq!(
            format_sidebar_host_name("Dev", "host-1", true),
            "Dev (远端)"
        );
        assert_eq!(
            format_sidebar_host_name("Dev", "host-1", false),
            "Dev (Remote)"
        );
    }

    #[test]
    fn remote_service_whitelist_allows_host_services_and_isolates_desktop_local_services() {
        for allowed in [
            "options",
            "sessions",
            "insights",
            "computer",
            "projects",
            "files",
            "git",
            "review",
            "search",
            "terminal",
            "usage",
            "inbox",
            "artifacts",
            "routines",
            "market",
            "bots",
            "workflows",
            "tasks",
            "roles",
            "memory",
            "migration",
            "providers",
            "providerBridge",
            "access",
            "worktrees",
            "recovery",
            "handoff",
            "turnundo",
            "sideagents",
            "admin",
            "commands",
            "rewind",
            "queueundo",
            "board",
        ] {
            assert!(
                is_allowed_remote_service(allowed),
                "expected {allowed} allowed"
            );
            assert!(!is_silent_local_service(allowed));
        }
        for silent in ["settings", "drafts", "account", "linkpreview"] {
            assert!(!is_allowed_remote_service(silent));
            assert!(is_silent_local_service(silent));
        }
        for blocked in [
            "hosts", "hosting", "tunnels", "remote", "rd", "ssh", "sharing", "devices",
        ] {
            assert!(!is_allowed_remote_service(blocked));
            assert!(!is_silent_local_service(blocked));
        }
    }

    #[test]
    fn host_load_push_and_reply_deserialize_cleanly() {
        let reply: RemoteReply = serde_json::from_value(serde_json::json!({
            "action": "loadWatch",
            "load": {
                "at": 10_000,
                "cpu": { "percent": 32.5, "cores": 8 },
                "memory": { "used": 4_000_000_000u64, "total": 16_000_000_000u64, "state": "normal" }
            }
        }))
        .unwrap();
        assert!(matches!(reply, RemoteReply::LoadWatch { load } if load.cpu.cores == 8));

        let push: RemotePush = serde_json::from_value(serde_json::json!({
            "event": "hostLoad",
            "workspaceId": "ws-1",
            "generation": 2,
            "load": {
                "at": 12_000,
                "cpu": { "percent": 41.0, "cores": 8 },
                "memory": { "used": 4_200_000_000u64, "total": 16_000_000_000u64, "state": "normal" }
            }
        }))
        .unwrap();
        assert!(matches!(
            push,
            RemotePush::HostLoad { workspace_id, generation: 2, .. } if workspace_id == "ws-1"
        ));

        let unwatch_ok: RemoteReply = serde_json::from_value(serde_json::json!({
            "action": "loadUnwatch",
            "ok": true
        }))
        .unwrap();
        assert!(matches!(unwatch_ok, RemoteReply::LoadUnwatch {}));
        let unwatch_false: RemoteReply = serde_json::from_value(serde_json::json!({
            "action": "loadUnwatch",
            "ok": false
        }))
        .unwrap();
        assert!(matches!(unwatch_false, RemoteReply::LoadUnwatch {}));
    }

    #[test]
    fn confirm_load_watch_distinguishes_loaded_unsupported_failed_and_disconnected() {
        let mut reg = Registry::default();
        let (cid, gen1) = reg.allocate_slot("host-load".into(), "Load Host".into());
        reg.begin_open(cid, 1);
        let _ = reg.confirm_open(
            1,
            Ok(RemoteReply::Open {
                workspace_id: "ws-load".into(),
                generation: gen1,
                host: None,
            }),
        );

        let load = HostLoad {
            at: 5_000,
            cpu: HostLoadCpu {
                percent: 25.0,
                cores: 4,
            },
            memory: HostLoadMemory {
                used: 2_000_000_000,
                total: 8_000_000_000,
                state: "normal".into(),
            },
            disk: None,
            io: None,
            network: None,
            battery: None,
            power: None,
            container: None,
        };

        reg.track_load_watch(cid, gen1, 10);
        assert_eq!(
            reg.confirm_load_watch(10, &Ok(RemoteReply::LoadWatch { load: load.clone() })),
            Some(LoadWatchOutcome::Loaded {
                client_id: cid,
                load,
            })
        );

        reg.track_load_watch(cid, gen1, 11);
        assert_eq!(
            reg.confirm_load_watch(11, &Err("unsupported_op".into())),
            Some(LoadWatchOutcome::Unsupported { client_id: cid })
        );

        reg.track_load_watch(cid, gen1, 12);
        assert_eq!(
            reg.confirm_load_watch(12, &Err("request_failed".into())),
            Some(LoadWatchOutcome::Failed {
                client_id: cid,
                code: "request_failed".into(),
            })
        );

        // Disconnecting clears pending load watches.
        reg.track_load_watch(cid, gen1, 13);
        let _ = reg.mark_disconnected(cid, gen1);
        assert_eq!(
            reg.confirm_load_watch(13, &Err("request_failed".into())),
            None
        );
    }

    #[test]
    fn generation_fencing_blocks_stale_frames_orphans_and_disconnects() {
        let mut reg = Registry::default();
        let (cid, gen1) = reg.allocate_slot("host-a".into(), "Host A".into());
        assert_eq!(gen1, 1);
        reg.begin_open(cid, 10);

        // Reconnect before gen1 open completes -> gen2 becomes active.
        let (host, gen2, old) = reg.prepare_reconnect(cid).unwrap();
        assert_eq!(host, "host-a");
        assert_eq!(gen2, 2);
        assert_eq!(old, None);
        reg.begin_open(cid, 11);

        // Late open reply for gen1 returns OrphanOpen so caller closes the leaked TS workspace.
        let orphan = reg.confirm_open(
            10,
            Ok(RemoteReply::Open {
                workspace_id: "ws-1".into(),
                generation: 1,
                host: None,
            }),
        );
        assert_eq!(
            orphan,
            OpenOutcome::OrphanOpen(CloseTarget {
                workspace_id: "ws-1".into(),
                generation: 1,
            })
        );

        // Confirm gen2 open.
        let opened = reg.confirm_open(
            11,
            Ok(RemoteReply::Open {
                workspace_id: "ws-2".into(),
                generation: 2,
                host: None,
            }),
        );
        assert!(matches!(
            opened,
            OpenOutcome::Opened { client_id, .. } if client_id == cid
        ));

        // Frames and terminal pushes for gen1 are dropped; gen2 routes cleanly.
        assert_eq!(reg.route_frame("ws-1", 1), None);
        assert_eq!(reg.route_frame("ws-2", 1), None);
        assert_eq!(reg.route_frame("ws-2", 2), Some(cid));
        assert_eq!(reg.apply_terminal_push("ws-1", 1), None);
        assert_eq!(reg.route_frame("ws-2", 2), Some(cid));

        // Terminal push for gen2 disconnects the slot and blocks all subsequent frames.
        assert_eq!(reg.apply_terminal_push("ws-2", 2), Some(cid));
        assert_eq!(reg.route_frame("ws-2", 2), None);
    }

    #[test]
    fn disconnect_all_marks_every_remote_slot_disconnected_and_prevents_stale_sends() {
        let mut reg = Registry::default();
        let (cid, gen1) = reg.allocate_slot("host-b".into(), "Host B".into());
        reg.begin_open(cid, 1);
        let _ = reg.confirm_open(
            1,
            Ok(RemoteReply::Open {
                workspace_id: "ws-b".into(),
                generation: gen1,
                host: None,
            }),
        );
        assert_eq!(reg.track_send(cid, gen1, 42), Some("ws-b".into()));
        let ids = reg.disconnect_all();
        assert_eq!(ids, vec![cid]);
        assert_eq!(reg.route_frame("ws-b", gen1), None);
        assert_eq!(reg.track_send(cid, gen1, 43), None);
        assert_eq!(
            reg.confirm_send(42, Ok(RemoteReply::Send { ok: true })),
            SendOutcome::Ignored
        );
    }
}
