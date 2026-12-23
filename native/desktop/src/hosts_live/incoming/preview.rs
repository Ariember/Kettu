//! In-memory controls for the offline demonstration. No listener, QR code,
// credential, relay or file transfer is created in this mode.
use super::{HostState, Relay, RelayPool, Snapshot, data::TransferStatus};
use crate::{
    Workbench,
    hosts_live::{IdentityStatus, RelayDiscovery, RelayState, Snapshot as Hosts},
};
use gpui::Context;
use serde_json::Value;

fn defaults(name: &str, cloud: bool) -> Snapshot {
    Snapshot {
        revision: 1,
        name: name.to_owned(),
        named: false,
        cloud,
        enabled: false,
        direct_enabled: true,
        configured_port: None,
        port: None,
        web_enabled: false,
        web_available: false,
        web_error: false,
        web_push_ready: false,
        prevent_sleep: "off".into(),
        state: HostState::Off,
        reason: None,
        plain_text_key: false,
        addresses: Vec::new(),
        own_addresses: Vec::new(),
        listen: None,
        listen_on: Vec::new(),
        unavailable: Vec::new(),
        sessions: Vec::new(),
        devices: Vec::new(),
        discovery: None,
        pairing: None,
        relay: Relay {
            pools: ["community", "official"]
                .map(|slot| RelayPool {
                    slot: slot.to_owned(),
                    url: None,
                    alias: None,
                    pinned: false,
                    web: false,
                    webhooks: None,
                    name: None,
                    enabled: slot == "community",
                    state: "off".into(),
                    connected: 0,
                    rtt: None,
                    nodes: Vec::new(),
                })
                .to_vec(),
            discoverable: true,
            ..Default::default()
        },
        allow_user_forwards: true,
        allow_lan_forwards: false,
        inbox_confirm: false,
        inbox_min_free: 512 * 1024 * 1024,
        inbox_custom_dir: false,
        data: Some(TransferStatus::preview()),
    }
}

impl Workbench {
    pub(crate) fn prepare_hosting_preview(&mut self) {
        debug_assert!(self.live.is_none());
        let cloud = self.settings.use_kettu_cloud;
        self.live_hosts
            .incoming
            .snapshot
            .get_or_insert_with(|| defaults(&self.sidebar.host_name, cloud))
            .cloud = cloud;
        self.live_hosts.snapshot.get_or_insert_with(|| Hosts {
            revision: 1,
            self_device_id: None,
            hosts: Vec::new(),
            pairing: None,
            identity: IdentityStatus::default(),
            auto_update_ssh_daemons: None,
            wsl_adds: Vec::new(),
            connect_all: None,
            relay_nodes: Vec::new(),
            relay_preference_unavailable: false,
            relay: Some(RelayDiscovery {
                state: RelayState::Off,
                enabled: false,
                reason: None,
                candidates: Vec::new(),
            }),
        });
    }

    pub(crate) fn hosting_needs_service(&mut self, cx: &mut Context<Self>) {
        self.notice(
            self.theme.tr(
                "Connect to the local service to use this feature.",
                "连接本机服务后即可使用此功能。",
            ),
            cx,
        );
    }

    pub(super) fn preview_hosting_change(
        &mut self,
        field: &str,
        value: &Value,
        slot: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        debug_assert!(self.live.is_none());
        let state = &mut self.live_hosts.incoming;
        let Some(host) = state.snapshot.as_mut() else {
            return;
        };
        match (field, value) {
            ("enabled", Value::Bool(on)) => {
                host.enabled = *on;
                self.settings.remote_access = *on;
                state.invite_after_start = false;
            }
            ("direct", Value::Bool(on)) => host.direct_enabled = *on,
            ("listen", value) => {
                host.listen = if value.is_null() {
                    None
                } else {
                    serde_json::from_value(value.clone()).ok()
                };
            }
            ("addAddress", Value::String(address)) => host.own_addresses.push(address.clone()),
            ("removeAddress", Value::String(address)) => host
                .own_addresses
                .retain(|old| !old.eq_ignore_ascii_case(address)),
            ("port", Value::Number(n)) => {
                host.configured_port = n.as_u64().and_then(|v| u16::try_from(v).ok())
            }
            ("allowUserForwards", Value::Bool(on)) => host.allow_user_forwards = *on,
            ("allowLanForwards", Value::Bool(on)) => host.allow_lan_forwards = *on,
            ("discoverable", Value::Bool(on)) => host.relay.discoverable = *on,
            ("inboxConfirm", Value::Bool(on)) => host.inbox_confirm = *on,
            ("inboxMinFree", Value::Number(n)) if let Some(bytes) = n.as_u64() => {
                host.inbox_min_free = bytes
            }
            ("preventSleep", Value::String(choice)) => host.prevent_sleep.clone_from(choice),
            ("relayMode", Value::String(choice)) => {
                host.relay.mode = if choice == "auto" {
                    super::pools::RoutingMode::Auto
                } else {
                    super::pools::RoutingMode::Priority
                };
            }
            ("webhookRelayId", Value::String(id)) => {
                host.relay.webhook_relay_id = Some(id.clone());
            }
            ("webhookRelayId", Value::Null) => {
                host.relay.webhook_relay_id = None;
            }
            ("name", Value::String(_) | Value::Null) => {
                let name = value.as_str().filter(|s| *s != self.sidebar.host_name);
                host.named = name.is_some();
                host.name = name.unwrap_or(&self.sidebar.host_name).to_owned();
                state.renaming_self = false;
                state.name_input = None;
            }
            ("pool", Value::Bool(on)) => {
                if let Some(pool) = host
                    .relay
                    .pools
                    .iter_mut()
                    .find(|p| Some(p.slot.as_str()) == slot)
                {
                    pool.enabled = *on;
                }
            }
            ("move", target) => {
                let pools = &mut host.relay.pools;
                if let Some(i) = pools.iter().position(|p| Some(p.slot.as_str()) == slot) {
                    let next = match target.as_i64() {
                        Some(-1) => i.checked_sub(1),
                        Some(1) => Some(i + 1),
                        _ => pools
                            .iter()
                            .position(|p| Some(p.slot.as_str()) == target.as_str()),
                    };
                    if let Some(j) = next.filter(|j| *j < pools.len() && *j != i) {
                        let moving = pools.remove(i);
                        pools.insert(j, moving);
                    }
                }
            }
            _ => return self.hosting_needs_service(cx),
        }
        host.revision += 1;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn available_search_rows_follow_tunnel_and_remote_preferences() {
        let mut host = defaults("Host", true);
        for id in [
            "remote-prevent-sleep",
            "remote-devices",
            "remote-topology",
            "remote-direct-listen",
            "remote-direct-own",
            "remote-add-device",
            "remote-forwards-active",
        ] {
            assert!(!host.has_setting_row(id));
        }
        host.enabled = true;
        for id in [
            "remote-prevent-sleep",
            "remote-devices",
            "remote-topology",
            "remote-direct-listen",
            "remote-direct-own",
            "remote-add-device",
            "remote-forwards-active",
        ] {
            assert!(host.has_setting_row(id));
        }
        assert!(!host.has_setting_row("remote-inbox-recent"));
        host.allow_user_forwards = false;
        assert!(!host.has_setting_row("remote-lan-forwards"));
        assert!(!host.has_setting_row("remote-forwards-active"));
        assert!(host.has_setting_row("remote-user-forwards"));
    }
    #[test]
    fn preview_has_preferences_but_no_live_connections() {
        let host = defaults("Preview", true);
        assert!(!host.enabled);
        assert!(!host.can_invite());
        assert!(host.pairing.is_none() && host.devices.is_empty());
        assert!(host.direct_enabled && host.allow_user_forwards && !host.allow_lan_forwards);
        assert_eq!(host.inbox_min_free, 512 * 1024 * 1024);
    }
}
