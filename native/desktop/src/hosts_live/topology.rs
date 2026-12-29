//! Interactive network topology state, overlay lifecycle, and host/device actions.
pub(crate) mod graph;
pub(crate) mod inspector;
mod layout;
pub(crate) mod model;
pub(crate) mod overlay;

use std::collections::HashMap;

use gpui::{AppContext as _, Context, Div, Entity, FocusHandle, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::json;

use crate::{
    Workbench,
    hosts_live::{
        ActionNotice, PendingKind,
        incoming::{self, now_unix_ms},
    },
    settings::{SectionId, SubPage},
};

use self::model::{
    AccountState, PathChange, PathKind, TopoEnd, Topology, build_topology, via_name,
};

pub(crate) const ZOOM_MIN: f32 = 0.7;
pub(crate) const ZOOM_MAX: f32 = 1.4;
pub(crate) const DROP_SLACK_MS: i64 = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireHostLink {
    pub(crate) via: String,
    #[serde(default)]
    pub(crate) rtt: Option<u32>,
    #[serde(default)]
    pub(crate) rtt_scope: Option<String>,
    #[serde(default)]
    pub(crate) relay_name: Option<String>,
    #[serde(default)]
    pub(crate) relay_pool: Option<String>,
    #[serde(default)]
    pub(crate) address: Option<String>,
    #[serde(default)]
    pub(crate) standby_via: Option<String>,
    #[serde(default)]
    pub(crate) standby_relay_name: Option<String>,
    #[serde(default)]
    pub(crate) signal_relay_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireFleetDevice {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) platform: Option<String>,
    #[serde(default)]
    pub(crate) online: bool,
    #[serde(default)]
    pub(crate) last_connected_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireFleetRelay {
    pub(crate) pool: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) rtt: Option<u32>,
    pub(crate) state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireFleetSession {
    pub(crate) device: String,
    pub(crate) via: String,
    #[serde(default)]
    pub(crate) relay: Option<String>,
    #[serde(default)]
    pub(crate) address: Option<String>,
    #[serde(default)]
    pub(crate) rtt: Option<u32>,
    #[serde(default)]
    pub(crate) since: i64,
    #[serde(default)]
    pub(crate) bytes_in: u64,
    #[serde(default)]
    pub(crate) bytes_out: u64,
    #[serde(default)]
    pub(crate) standby: Option<incoming::SessionPath>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireFleetStatus {
    pub(crate) report: String,
    #[serde(default)]
    pub(crate) devices: Vec<WireFleetDevice>,
    #[serde(default)]
    pub(crate) sessions: Vec<WireFleetSession>,
    #[serde(default)]
    pub(crate) relays: Vec<WireFleetRelay>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    Local,
    Fleet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathToast {
    pub(crate) kind: Option<PathKind>,
    pub(crate) title: String,
    pub(crate) text: Option<String>,
}

struct RelaySearch {
    input: Entity<InputState>,
    _change: Subscription,
}

pub(crate) struct State {
    pub(crate) open: bool,
    pub(crate) scope: Scope,
    pub(crate) selected: Option<String>,
    pub(crate) details: bool,
    pub(crate) show_standby: bool,
    pub(crate) zoom: f32,
    pub(crate) unfolded_left: bool,
    pub(crate) unfolded_right: bool,
    pub(crate) show_all_links: bool,
    pub(crate) show_all_relays: bool,
    relay_search: Option<RelaySearch>,
    pub(crate) dropped_devices: HashMap<String, i64>,
    pub(crate) last_topology: Option<Topology>,
    pub(crate) toast: Option<PathToast>,
    pub(crate) focus: Option<FocusHandle>,
    previous_focus: Option<FocusHandle>,
    pub(crate) fleet_active: bool,
    fleet_tokens: Vec<u32>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            scope: Scope::Local,
            selected: None,
            details: false,
            show_standby: false,
            zoom: 1.0,
            unfolded_left: false,
            unfolded_right: false,
            show_all_links: false,
            show_all_relays: false,
            relay_search: None,
            dropped_devices: HashMap::new(),
            last_topology: None,
            toast: None,
            focus: None,
            previous_focus: None,
            fleet_active: false,
            fleet_tokens: Vec::new(),
        }
    }
}

impl State {
    pub(crate) fn select(&mut self, id: Option<String>, center: Option<&str>) {
        self.selected = id.filter(|entry| Some(entry.as_str()) != center);
        self.show_all_relays = false;
        self.relay_search = None;
    }

    pub(crate) fn side_open(&self) -> bool {
        self.details || self.selected.is_some()
    }

    pub(crate) fn search_composing(&self, cx: &gpui::App) -> bool {
        self.relay_search
            .as_ref()
            .is_some_and(|search| search.input.read(cx).is_composing())
    }

    pub(crate) fn zoom_by(&mut self, delta: f32) {
        let next = ((self.zoom + delta) * 10.0).round() / 10.0;
        self.zoom = next.clamp(ZOOM_MIN, ZOOM_MAX);
    }

    pub(crate) fn reset_zoom(&mut self) {
        self.zoom = 1.0;
    }

    pub(crate) fn record_dropped_device(&mut self, device_id: String, at_ms: i64) {
        self.dropped_devices.insert(device_id, at_ms);
    }

    pub(crate) fn was_device_dropped(&self, end: &TopoEnd) -> bool {
        let Some(device_id) = end.device_id.as_deref() else {
            return false;
        };
        let Some(&at) = self.dropped_devices.get(device_id) else {
            return false;
        };
        end.last_seen.unwrap_or(0) <= at + DROP_SLACK_MS
    }
}

fn current_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

impl Workbench {
    pub(crate) fn current_topology(&self, scope: Scope) -> Topology {
        let fallback = if self.sidebar.host_name.is_empty() {
            self.theme.setting("remote.topology.thisComputer")
        } else {
            self.sidebar.host_name.as_str()
        };
        build_topology(
            self.live_hosts.incoming.snapshot.as_ref(),
            self.live_hosts.snapshot.as_ref(),
            scope,
            fallback,
            current_os(),
        )
    }

    pub(crate) fn sync_topology_toast(&mut self) {
        if !self.live_hosts.topology.open {
            self.live_hosts.topology.last_topology = None;
            return;
        }
        let next = self.current_topology(self.live_hosts.topology.scope);
        let t = self.theme;
        if let Some(prev) = &self.live_hosts.topology.last_topology
            && let Some(change) = model::path_change(prev, &next)
        {
            self.live_hosts.topology.toast = Some(match change {
                PathChange::RelayDown { relay_name } => PathToast {
                    kind: None,
                    title: t
                        .setting("remote.topology.toast.failing")
                        .replace("{{relay}}", &relay_name),
                    text: None,
                },
                PathChange::LinkMoved {
                    end_name,
                    path,
                    via,
                    from_relay_down,
                    from_relay_name,
                    to_relay_name,
                } => {
                    let path_label = match to_relay_name {
                        Some(relay) => format!("{} · {relay}", via_name(t, &via)),
                        None => via_name(t, &via).to_owned(),
                    };
                    if from_relay_down {
                        PathToast {
                            kind: Some(path),
                            title: t
                                .setting("remote.topology.toast.failedOver")
                                .replace("{{name}}", &end_name)
                                .replace("{{path}}", &path_label),
                            text: from_relay_name.map(|relay| {
                                t.setting("remote.topology.toast.failBack")
                                    .replace("{{relay}}", &relay)
                            }),
                        }
                    } else {
                        PathToast {
                            kind: Some(path),
                            title: t
                                .setting("remote.topology.toast.switched")
                                .replace("{{name}}", &end_name)
                                .replace("{{path}}", &path_label),
                            text: Some(
                                t.setting("remote.topology.toast.makeBeforeBreak")
                                    .to_owned(),
                            ),
                        }
                    }
                }
            });
        }
        self.live_hosts.topology.last_topology = Some(next);
    }

    pub(crate) fn open_topology_overlay(
        &mut self,
        select: Option<String>,
        details: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let topo = self.current_topology(self.live_hosts.topology.scope);
        if !self.live_hosts.topology.open {
            self.live_hosts.topology.previous_focus = window.focused(cx);
            let focus = self
                .live_hosts
                .topology
                .focus
                .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone();
            focus.focus(window, cx);
        }
        self.live_hosts.topology.open = true;
        self.live_hosts.topology.details = details;
        self.live_hosts
            .topology
            .select(select, topo.center.as_deref());
        self.live_hosts.topology.last_topology = Some(topo);
        self.sync_fleet_topology(cx);
        cx.notify();
    }

    pub(crate) fn close_topology_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.live_hosts.topology.open {
            return false;
        }
        self.live_hosts.topology.open = false;
        self.live_hosts.topology.select(None, None);
        self.live_hosts.topology.details = false;
        self.live_hosts.topology.toast = None;
        self.live_hosts.topology.last_topology = None;
        self.sync_fleet_topology(cx);
        let previous = self.live_hosts.topology.previous_focus.take();
        previous
            .unwrap_or_else(|| self.focus.clone())
            .focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn sync_fleet_topology(&mut self, cx: &mut Context<Self>) {
        let want_active =
            self.live_hosts.topology.open && self.live_hosts.topology.scope == Scope::Fleet;
        if self.live_hosts.topology.fleet_active == want_active {
            return;
        }
        if self.live.is_none() {
            if !want_active {
                self.live_hosts.topology.fleet_active = false;
                self.live_hosts.topology.fleet_tokens.clear();
            }
            return;
        }
        if let Some(token) = self.send_service(
            "hosts",
            0,
            json!({ "action": "fleetTopology", "active": want_active }),
            cx,
        ) {
            self.live_hosts.topology.fleet_active = want_active;
            self.live_hosts.topology.fleet_tokens.push(token);
        } else if !want_active {
            self.live_hosts.topology.fleet_active = false;
        }
    }

    pub(super) fn receive_fleet_topology(&mut self, token: u32) -> bool {
        if token == 0 {
            return false;
        }
        if let Some(pos) = self
            .live_hosts
            .topology
            .fleet_tokens
            .iter()
            .position(|&t| t == token)
        {
            self.live_hosts.topology.fleet_tokens.swap_remove(pos);
            return true;
        }
        false
    }

    pub(crate) fn topology_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &mut self.live_hosts.topology;
        if state.open
            && state.relay_search.is_none()
            && state
                .selected
                .as_deref()
                .and_then(model::RelayPool::from_node_id)
                .is_some()
        {
            let placeholder = self.theme.setting("remote.topology.inspector.find");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let change = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            state.relay_search = Some(RelaySearch {
                input,
                _change: change,
            });
        }
        self.render_topology_overlay(window, cx)
    }

    pub(crate) fn test_topology_all(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.hosting_needs_service(cx);
            return;
        }
        if let Some(inc) = &self.live_hosts.incoming.snapshot
            && inc.enabled
            && !self.live_hosts.incoming.is_busy()
            && !inc.relay.measuring
        {
            self.request_hosting(
                json!({ "action": "measure" }),
                incoming::PendingKind::Mutation(None),
                cx,
            );
        }
        if let Some(hosts) = &self.live_hosts.snapshot
            && !hosts.relay_nodes.is_empty()
            && !self.live_hosts.is_busy()
        {
            let revision = hosts.revision;
            self.request_hosts(
                json!({ "action": "measureNodes", "expectedRevision": revision }),
                PendingKind::Mutation(None),
                cx,
            );
        }
    }

    pub(crate) fn stage_disconnect_live_host(
        &mut self,
        host_id: String,
        also_device_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            self.hosting_needs_service(cx);
            return;
        }
        let Some(snapshot) = &self.live_hosts.snapshot else {
            return;
        };
        let Some(host) = snapshot.host(&host_id) else {
            return;
        };
        if !(host.online || (host.is_ssh && host.state == super::HostConnState::Connecting))
            || self.live_hosts.is_busy()
        {
            return;
        }
        let revision = snapshot.revision;
        let name = host.name.clone();
        let t = self.theme;
        let mut body = t
            .setting("remote.topology.disconnect.computerBody")
            .replace("{{name}}", &name);
        if also_device_id.is_some() {
            body.push(' ');
            body.push_str(t.setting("remote.topology.disconnect.computerAlso"));
        }
        self.settings.request_confirmation(
            t.setting("remote.topology.disconnect.computerTitle")
                .replace("{{name}}", &name),
            body,
            t.setting("remote.topology.disconnect.confirm"),
            window,
            cx,
            move |this, _, cx| {
                let Some(current) = this.live_hosts.snapshot.as_ref() else {
                    return;
                };
                if current.revision != revision || this.live_hosts.is_busy() {
                    this.live_hosts.record_error("conflict".to_owned());
                    cx.notify();
                    return;
                }
                this.request_hosts(
                    json!({
                        "action": "disconnect",
                        "hostId": host_id,
                        "confirmed": true,
                        "expectedRevision": revision,
                    }),
                    PendingKind::Mutation(Some(ActionNotice::HostDisconnected(name.clone()))),
                    cx,
                );
                if let Some(device_id) = also_device_id.clone()
                    && let Some(inc) = this.live_hosts.incoming.snapshot.as_ref()
                    && !this.live_hosts.incoming.is_busy()
                    && inc.session(&device_id).is_some()
                {
                    let inc_rev = inc.revision;
                    this.live_hosts
                        .topology
                        .record_dropped_device(device_id.clone(), now_unix_ms());
                    this.request_hosting(
                        json!({
                            "action": "disconnectDevice",
                            "deviceId": device_id,
                            "confirmed": true,
                            "revision": inc_rev,
                        }),
                        incoming::PendingKind::Mutation(Some(
                            incoming::ActionNotice::DeviceDisconnected(name.clone()),
                        )),
                        cx,
                    );
                }
            },
        );
    }

    pub(crate) fn open_topology_end(
        &mut self,
        end: &TopoEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_topology_overlay(window, cx);
        if end.account == Some(AccountState::Available)
            && let Some(cand_id) = end.candidate_id.clone()
        {
            self.settings.open_section(SectionId::Hosts);
            self.settings.subpage = None;
            self.stage_pair_relay_candidate(cand_id, cx);
            return;
        }
        if end.kind == model::EndKind::Device {
            if let Some(Some(host_id)) = end.paired_with.first() {
                self.settings.open_section(SectionId::Hosts);
                self.settings.subpage = Some(SubPage::HostDetail(host_id.clone()));
                cx.notify();
                return;
            }
            if let Some(device_id) = end.device_id.clone() {
                self.open_device_detail(device_id, cx);
                return;
            }
        }
        if let Some(host_id) = end.host_id.clone() {
            self.settings.open_section(SectionId::Hosts);
            self.settings.subpage = Some(SubPage::HostDetail(host_id));
            cx.notify();
        }
    }

    pub(crate) fn open_topology_relay_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_topology_overlay(window, cx);
        self.settings.open_section(SectionId::Remote);
        self.settings.subpage = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_state_zoom_selection_and_dropped_device_window() {
        let mut state = State::default();
        assert_eq!(state.zoom, 1.0);
        state.zoom_by(-0.5);
        assert_eq!(state.zoom, ZOOM_MIN);
        state.zoom_by(1.0);
        assert_eq!(state.zoom, ZOOM_MAX);
        state.reset_zoom();
        assert_eq!(state.zoom, 1.0);

        state.select(Some("computer:local".into()), Some("computer:local"));
        assert!(state.selected.is_none());
        assert!(!state.side_open());
        state.select(Some("device:d1".into()), Some("computer:local"));
        assert_eq!(state.selected.as_deref(), Some("device:d1"));
        assert!(state.side_open());

        state.record_dropped_device("d1".into(), 100_000);
        let end = TopoEnd {
            id: "device:d1".into(),
            kind: model::EndKind::Device,
            name: "Phone".into(),
            kind_or_platform: "ios".into(),
            system: None,
            online: false,
            last_seen: Some(105_000),
            is_self: false,
            host_id: None,
            device_id: Some("d1".into()),
            paired_with: vec![None],
            report: None,
            candidate_id: None,
            account: None,
            disconnected: false,
        };
        assert!(state.was_device_dropped(&end));
        let reconnected = TopoEnd {
            last_seen: Some(120_000),
            ..end
        };
        assert!(!state.was_device_dropped(&reconnected));
    }
}
