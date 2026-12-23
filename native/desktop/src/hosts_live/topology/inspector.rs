//! Topology details sidebar mirroring upstream `topology-inspector.tsx` and
//! `topology-disconnect.tsx`: Overview, EndInspector, PoolInspector, RelayInspector.
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px};

use crate::{
    Workbench,
    hosts_live::{
        incoming::{device_platform_icon, now_unix_ms},
        platform_icon,
        view::{PillTone, button, danger_btn, ghost_btn, secondary_btn, status_pill},
    },
    settings::controls::switch_btn,
    ui::{Theme, col, icon, row},
};

use super::{
    Scope,
    model::{
        AccountState, DisconnectPlan, EndKind, FleetReport, LinkDirection, POOL_INSPECTOR_ORDER,
        PathKind, RelayPool, RelayState, RttScope, TopoEnd, TopoLink, TopoRelay, Topology,
        disconnect_plan, failover_order, format_bytes, format_since, how_text, link_direction,
        pool_nodes, pool_relays_text, relay_state_text, remote_desktop_allowed, rtt_text, via_name,
    },
};

const LINKS_SHOWN: usize = 8;
const RELAYS_SHOWN: usize = 10;

fn swatch(t: Theme, kind: PathKind, dashed: bool) -> Div {
    if dashed {
        div()
            .w(px(12.))
            .h(px(2.))
            .flex_shrink_0()
            .border_t(px(2.))
            .border_dashed()
            .border_color(t.c(kind.token()))
    } else {
        div()
            .w(px(12.))
            .h(px(3.))
            .flex_shrink_0()
            .rounded(px(2.))
            .bg(t.c(kind.token()))
    }
}

fn note(t: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(t.ui - 1.5))
        .line_height(px(17.))
        .text_color(t.c("shell-muted"))
        .child(text.into())
}

fn section_head(t: Theme, title: &str, right: Option<gpui::AnyElement>) -> Div {
    row()
        .w_full()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(title.to_owned())),
        )
        .when_some(right, |el, r| el.child(r))
}

fn kv_cell(t: Theme, label: &str, value: String, accent: Option<gpui::Hsla>) -> Div {
    col()
        .flex_1()
        .min_w(px(110.))
        .p(px(9.))
        .gap(px(2.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .child(
            div()
                .text_size(px(t.ui - 2.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div()
                .truncate()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent.unwrap_or_else(|| t.c("shell-strong")))
                .child(SharedString::from(value)),
        )
}

fn idle_pool_text(t: Theme, relays: &[&TopoRelay]) -> String {
    if relays.iter().all(|r| r.state == RelayState::Down) {
        return t.setting("remote.topology.relayState.down").to_owned();
    }
    let fastest = relays.iter().filter_map(|r| r.rtt).min();
    let standby = t.setting("remote.topology.relayState.standby");
    match fastest {
        None => standby.to_owned(),
        Some(ms) => {
            let suffix = if relays.len() > 1 {
                t.setting("remote.topology.inspector.fastest")
            } else {
                t.setting("remote.topology.ms")
            }
            .replace("{{ms}}", &ms.to_string());
            format!("{standby} · {suffix}")
        }
    }
}

fn direction_label(t: Theme, topology: &Topology, link: &TopoLink) -> String {
    match link_direction(topology, link) {
        LinkDirection::Here => t.setting("remote.topology.tip.in").to_owned(),
        LinkDirection::Both => t.setting("remote.topology.tip.both").to_owned(),
        LinkDirection::There(name) => t
            .setting("remote.topology.tip.to")
            .replace("{{name}}", &name),
    }
}

impl Workbench {
    pub(crate) fn render_topology_inspector(
        &self,
        topology: &Topology,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = self.live_hosts.topology.selected.as_deref();
        if let Some(pool) = selected.and_then(RelayPool::from_node_id) {
            return self.render_pool_inspector(topology, pool, cx);
        }
        if let Some(relay) = selected.and_then(|id| topology.relay(id)) {
            return self.render_relay_inspector(topology, relay, cx);
        }
        if let Some(end) = selected
            .filter(|id| Some(*id) != topology.center.as_deref())
            .and_then(|id| topology.end(id))
        {
            return self.render_end_inspector(topology, end, cx);
        }
        self.render_overview_inspector(topology, cx)
    }

    fn render_overview_inspector(&self, topology: &Topology, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.topology;
        let fleet = state.scope == Scope::Fleet;
        let total_links = topology.links.len();
        let shown_links = if state.show_all_links {
            &topology.links[..]
        } else {
            &topology.links[..total_links.min(LINKS_SHOWN)]
        };

        let count_key = if !t.zh && total_links == 1 {
            "remote.topology.inspector.count_one"
        } else {
            "remote.topology.inspector.count_other"
        };
        let count_label = t
            .setting(count_key)
            .replace("{{count}}", &total_links.to_string());

        let mut links_sec = col().gap(px(6.)).child(section_head(
            t,
            t.setting("remote.topology.inspector.links"),
            Some(
                div()
                    .text_size(px(t.ui - 2.))
                    .text_color(t.c("shell-faint"))
                    .child(SharedString::from(count_label))
                    .into_any_element(),
            ),
        ));
        if shown_links.is_empty() {
            links_sec = links_sec.child(note(t, t.setting("remote.topology.inspector.noLinks")));
        }
        for (idx, link) in shown_links.iter().enumerate() {
            let (Some(from), Some(to)) = (topology.end(&link.from), topology.end(&link.to)) else {
                continue;
            };
            let target = if Some(link.from.as_str()) == topology.center.as_deref()
                || (fleet && from.is_self)
            {
                to
            } else {
                from
            };
            let title = if fleet {
                format!("{} → {}", from.name, to.name)
            } else {
                target.name.clone()
            };
            let mut sub_parts = vec![via_name(t, &link.via).to_owned()];
            if let Some(relay) = link
                .relay_id
                .as_deref()
                .and_then(|id| topology.relay(id))
                .map(|r| r.name.clone())
                .or_else(|| link.relay_name.clone())
            {
                sub_parts.push(relay);
            }
            let rtt = rtt_text(t, link).unwrap_or_default();
            let select_id = target.id.clone();
            let center_id = topology.center.clone();
            links_sec = links_sec.child(
                button(t, ("topo-insp-link", idx), &title)
                    .w_full()
                    .px(px(8.))
                    .py(px(7.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .hover(|d| d.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.live_hosts
                            .topology
                            .select(Some(select_id.clone()), center_id.as_deref());
                        cx.notify();
                    }))
                    .child(swatch(t, link.path, false))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(sub_parts.join(" · "))),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(rtt)),
                    ),
            );
        }
        if shown_links.len() < total_links {
            let key = if !t.zh && total_links == 1 {
                "remote.topology.inspector.allLinks_one"
            } else {
                "remote.topology.inspector.allLinks_other"
            };
            let label = t
                .setting(key)
                .replace("{{count}}", &total_links.to_string());
            links_sec = links_sec.child(ghost_btn(
                t,
                "topo-insp-all-links",
                &label,
                cx,
                |app, _, cx| {
                    app.live_hosts.topology.show_all_links = true;
                    cx.notify();
                },
            ));
        }

        // Relays section grouped by pool.
        let in_use_pools = pool_nodes(topology, false);
        let relay_settings_btn = ghost_btn(
            t,
            "topo-insp-relay-settings",
            t.setting("remote.topology.inspector.relaySettings"),
            cx,
            |app, window, cx| app.open_topology_relay_settings(window, cx),
        );
        let mut relays_sec = col().gap(px(6.)).child(section_head(
            t,
            t.setting("remote.topology.inspector.relays"),
            Some(relay_settings_btn.into_any_element()),
        ));
        let mut any_pool = false;
        for (idx, &pool) in POOL_INSPECTOR_ORDER.iter().enumerate() {
            let pool_relays: Vec<&TopoRelay> =
                topology.relays.iter().filter(|r| r.pool == pool).collect();
            if pool_relays.is_empty() {
                continue;
            }
            any_pool = true;
            let active_node = in_use_pools.iter().find(|n| n.pool == pool);
            let sub = if let Some(active) = active_node {
                t.setting("remote.topology.inspector.nowThrough")
                    .replace("{{relays}}", &pool_relays_text(t, &active.relays))
            } else {
                idle_pool_text(t, &pool_relays)
            };
            let count_key = if !t.zh && pool_relays.len() == 1 {
                "remote.topology.inspector.relayCount_one"
            } else {
                "remote.topology.inspector.relayCount_other"
            };
            let count_str = t
                .setting(count_key)
                .replace("{{count}}", &pool_relays.len().to_string());
            let pool_id = pool.node_id().to_owned();
            relays_sec = relays_sec.child(
                button(t, ("topo-insp-pool", idx), pool.title(t))
                    .w_full()
                    .px(px(8.))
                    .py(px(7.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .hover(|d| d.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.live_hosts.topology.select(Some(pool_id.clone()), None);
                        cx.notify();
                    }))
                    .child(swatch(t, pool.path_kind(), active_node.is_none()))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(pool.title(t)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(sub)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(count_str)),
                    )
                    .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
            );
        }
        if !any_pool {
            relays_sec = relays_sec.child(note(t, t.setting("remote.topology.noRelays")));
        } else if topology.relays.len() > 1 {
            relays_sec =
                relays_sec.child(note(t, t.setting("remote.topology.inspector.relayNote")));
        }

        let standby_on = state.show_standby;
        let standby_row = row()
            .w_full()
            .justify_between()
            .py(px(6.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-ink"))
                    .child(t.setting("remote.topology.showStandby")),
            )
            .child(
                switch_btn(
                    t,
                    "topo-show-standby",
                    standby_on,
                    false,
                    cx,
                    move |app, _, cx| {
                        app.live_hosts.topology.show_standby = !standby_on;
                        cx.notify();
                    },
                )
                .aria_label(t.setting("remote.topology.showStandby")),
            );

        let test_btn = secondary_btn(
            t,
            "topo-insp-test-all",
            t.setting("remote.topology.testAll"),
            Some("DashboardSpeed01Icon"),
            cx,
            |app, _, cx| app.test_topology_all(cx),
        );

        col()
            .gap(px(14.))
            .child(links_sec)
            .child(relays_sec)
            .child(standby_row)
            .child(row().gap(px(8.)).child(test_btn))
    }

    fn render_end_inspector(
        &self,
        topology: &Topology,
        end: &TopoEnd,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let now = now_unix_ms();
        let back = ghost_btn(
            t,
            "topo-insp-back-end",
            t.setting("remote.topology.allDetails"),
            cx,
            |app, _, cx| {
                app.live_hosts.topology.selected = None;
                app.live_hosts.topology.details = true;
                cx.notify();
            },
        );
        let sub = if end.kind == EndKind::Device {
            end.system
                .as_deref()
                .unwrap_or(&end.kind_or_platform)
                .to_owned()
        } else if end.is_self {
            t.setting("remote.topology.thisComputer").to_owned()
        } else if end.account.is_some() {
            t.setting("remote.topology.accountComputer").to_owned()
        } else {
            t.setting("remote.topology.computer").to_owned()
        };
        let (pill_tone, pill_label) = if end.account == Some(AccountState::RemoteOff) {
            (
                PillTone::Warning,
                t.setting("remote.topology.account.remote_off"),
            )
        } else if end.online {
            (PillTone::Success, t.setting("remote.devices.online"))
        } else {
            (PillTone::Neutral, t.setting("remote.topology.offline"))
        };
        let icon_name = if end.kind == EndKind::Device {
            device_platform_icon(&end.kind_or_platform)
        } else {
            platform_icon(&end.kind_or_platform)
        };
        let head = col().gap(px(8.)).child(row().child(back)).child(
            row()
                .gap(px(10.))
                .child(
                    row()
                        .size(px(32.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(icon(icon_name, 17., t.c("shell-strong"))),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui + 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(end.name.clone())),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(sub)),
                        ),
                )
                .child(status_pill(t, pill_tone, pill_label)),
        );

        // Account computer not yet paired.
        if let Some(account) = end.account
            && account != AccountState::Offline
        {
            let text = match account {
                AccountState::Available => t.setting("remote.topology.inspector.account.available"),
                AccountState::RemoteOff => {
                    t.setting("remote.topology.inspector.account.remote_off")
                }
                AccountState::Offline => "",
            };
            let end_clone = end.clone();
            return col().gap(px(12.)).child(head).child(note(t, text)).when(
                account == AccountState::Available,
                |el| {
                    el.child(row().child(secondary_btn(
                        t,
                        "topo-insp-connect-account",
                        t.setting("remote.topology.inspector.connect"),
                        None,
                        cx,
                        move |app, window, cx| app.open_topology_end(&end_clone, window, cx),
                    )))
                },
            );
        }

        let link = topology
            .links
            .iter()
            .find(|l| l.from == end.id || l.to == end.id);

        // Action buttons (Test, Details, Reconnect, Disconnect...).
        let mut actions = row().flex_wrap().gap(px(6.));
        if link.is_some() {
            actions = actions.child(secondary_btn(
                t,
                "topo-insp-test-end",
                t.setting("remote.topology.inspector.test"),
                Some("DashboardSpeed01Icon"),
                cx,
                |app, _, cx| app.test_topology_all(cx),
            ));
        }
        if end.kind == EndKind::Device || end.host_id.is_some() {
            let open_label = if end.kind == EndKind::Device {
                t.setting("remote.topology.inspector.deviceDetails")
            } else {
                t.setting("remote.topology.inspector.computerDetails")
            };
            let end_clone = end.clone();
            actions = actions.child(secondary_btn(
                t,
                "topo-insp-open-end",
                open_label,
                None,
                cx,
                move |app, window, cx| app.open_topology_end(&end_clone, window, cx),
            ));
        }
        if end.disconnected
            && let Some(host_id) = end.host_id.clone()
        {
            actions = actions.child(secondary_btn(
                t,
                "topo-insp-reconnect",
                t.setting("remote.topology.disconnect.reconnect"),
                Some("RefreshIcon"),
                cx,
                move |app, _, cx| app.reconnect_live_host(host_id.clone(), cx),
            ));
        }
        let mut blocked_note: Option<String> = None;
        if let Some(plan) = disconnect_plan(topology, end) {
            match plan {
                DisconnectPlan::Drop { device_id, host_id } => {
                    actions = actions.child(danger_btn(
                        t,
                        "topo-insp-disconnect",
                        t.setting("remote.topology.disconnect.button"),
                        false,
                        cx,
                        move |app, window, cx| {
                            if let Some(hid) = host_id.clone() {
                                app.stage_disconnect_live_host(hid, device_id.clone(), window, cx);
                            } else if let Some(did) = device_id.clone() {
                                app.live_hosts
                                    .topology
                                    .record_dropped_device(did.clone(), now_unix_ms());
                                app.stage_disconnect_hosting_device(did, window, cx);
                            }
                        },
                    ));
                }
                DisconnectPlan::IsSelf => {
                    blocked_note = Some(t.setting("remote.topology.disconnect.self").to_owned());
                }
                DisconnectPlan::Elsewhere { at_name } => {
                    blocked_note = Some(
                        t.setting("remote.topology.disconnect.elsewhere")
                            .replace("{{name}}", &at_name),
                    );
                }
            }
        }
        let actions_block = col()
            .gap(px(6.))
            .child(actions)
            .when_some(blocked_note, |el, msg| el.child(note(t, msg)));

        let fleet = self.live_hosts.topology.scope == Scope::Fleet;
        let report_note = (fleet && end.kind == EndKind::Computer)
            .then_some(end.report)
            .flatten()
            .and_then(|report| match report {
                FleetReport::Ok => None,
                FleetReport::Old => Some(t.setting("remote.topology.inspector.report.old")),
                FleetReport::Offline => Some(t.setting("remote.topology.inspector.report.offline")),
            });

        let Some(link) = link else {
            let last_seen_text = format_since(t, end.last_seen, now)
                .map(|ago| {
                    t.setting("remote.topology.inspector.lastSeenAgo")
                        .replace("{{time}}", &ago)
                })
                .unwrap_or_else(|| {
                    t.setting("remote.topology.inspector.notConnected")
                        .to_owned()
                });
            let dropped_note = if end.disconnected {
                Some(t.setting("remote.topology.disconnect.computerDone"))
            } else if self.live_hosts.topology.was_device_dropped(end) {
                Some(t.setting("remote.topology.disconnect.deviceDone"))
            } else {
                None
            };
            return col()
                .gap(px(12.))
                .child(head)
                .child(
                    col()
                        .gap(px(4.))
                        .child(section_head(
                            t,
                            t.setting("remote.topology.inspector.lastSeen"),
                            None,
                        ))
                        .child(note(t, last_seen_text))
                        .when_some(dropped_note, |el, msg| el.child(note(t, msg)))
                        .when_some(report_note, |el, msg| el.child(note(t, msg))),
                )
                .child(actions_block);
        };

        let end_name_of = |id: &str| -> String {
            let Some(node) = topology.end(id) else {
                return String::new();
            };
            if node.is_self {
                t.setting("remote.topology.selfName")
                    .replace("{{name}}", &node.name)
            } else {
                node.name.clone()
            }
        };
        let relay = link.relay_id.as_deref().and_then(|id| topology.relay(id));
        let (mid_title, mid_sub) = if let Some(r) = relay {
            (
                format!("{} · {}", r.pool.title(t), r.name),
                t.setting("remote.topology.inspector.ciphertext").to_owned(),
            )
        } else if link.via == "p2p" {
            let sub = link
                .signal_relay_name
                .as_deref()
                .map(|r| {
                    t.setting("remote.topology.inspector.signalVia")
                        .replace("{{relay}}", r)
                })
                .unwrap_or_else(|| t.setting("remote.topology.inspector.noRelay").to_owned());
            (
                t.setting("remote.topology.inspector.natPunched").to_owned(),
                sub,
            )
        } else if link.via == "ssh" {
            (
                via_name(t, &link.via).to_owned(),
                t.setting("remote.topology.inspector.sshForward").to_owned(),
            )
        } else {
            let sub = link
                .address
                .as_deref()
                .map(|a| {
                    t.setting("remote.topology.inspector.address")
                        .replace("{{address}}", a)
                })
                .unwrap_or_else(|| t.setting("remote.topology.inspector.noRelay").to_owned());
            (via_name(t, &link.via).to_owned(), sub)
        };

        let path_color = t.c(link.path.token());
        let chain_card = col()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_l(px(3.))
            .border_color(path_color)
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .border_2()
                            .border_color(path_color),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(end_name_of(&link.from))),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(div().size(px(8.)).rounded_full().bg(path_color))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(mid_title)),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(mid_sub)),
                            ),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .border_2()
                            .border_color(path_color),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(end_name_of(&link.to))),
                    ),
            );

        let rtt_label = match link.rtt_scope {
            RttScope::Relay => t.setting("remote.topology.inspector.rttRelay"),
            RttScope::End => t.setting("remote.topology.inspector.rtt"),
        };
        let rtt_val = link
            .rtt
            .map(|ms| {
                t.setting("remote.topology.ms")
                    .replace("{{ms}}", &ms.to_string())
            })
            .unwrap_or_else(|| "—".to_owned());
        let since_val = format_since(t, link.since, now).unwrap_or_else(|| "—".to_owned());
        let bytes_val = match (link.bytes_in, link.bytes_out) {
            (Some(bi), Some(bo)) => format!("↓ {}  ↑ {}", format_bytes(bo), format_bytes(bi)),
            _ => "—".to_owned(),
        };
        let enc_val = format!("{} · Noise", t.setting("remote.topology.inspector.e2e"));

        let kv_grid = col()
            .gap(px(6.))
            .child(
                row()
                    .gap(px(6.))
                    .child(kv_cell(t, rtt_label, rtt_val, Some(path_color)))
                    .child(kv_cell(
                        t,
                        t.setting("remote.topology.inspector.connected"),
                        since_val,
                        None,
                    )),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(kv_cell(
                        t,
                        t.setting("remote.topology.inspector.transferred"),
                        bytes_val,
                        None,
                    ))
                    .child(kv_cell(
                        t,
                        t.setting("remote.topology.inspector.encryption"),
                        enc_val,
                        None,
                    )),
            );

        // Standby section.
        let standby_sec = col()
            .gap(px(5.))
            .child(section_head(
                t,
                t.setting("remote.topology.inspector.standby"),
                None,
            ))
            .child(if let Some(st) = &link.standby {
                let mut label = via_name(t, &st.via).to_owned();
                if let Some(r) = &st.relay_name {
                    label.push_str(" · ");
                    label.push_str(r);
                }
                row()
                    .gap(px(8.))
                    .child(swatch(t, st.path, true))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(label)),
                    )
                    .into_any_element()
            } else {
                note(t, t.setting("remote.topology.inspector.noStandby")).into_any_element()
            });

        // Failover order chips.
        let order = failover_order(topology, link);
        let mut chips = row().flex_wrap().gap(px(4.));
        for (i, kind) in order.into_iter().enumerate() {
            if i > 0 {
                chips = chips.child(
                    div()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("shell-faint"))
                        .child("→"),
                );
            }
            let active = kind == link.path;
            chips = chips.child(
                div()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(999.))
                    .bg(if active {
                        t.c(kind.token()).opacity(0.16)
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if active {
                        t.c(kind.token())
                    } else {
                        t.c("border-subtle")
                    })
                    .text_size(px(t.ui - 2.))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        t.c(kind.token())
                    } else {
                        t.c("shell-muted")
                    })
                    .child(kind.short_label(t)),
            );
        }
        let change_order = (link.via != "ssh").then(|| {
            ghost_btn(
                t,
                "topo-insp-change-order",
                t.setting("remote.topology.inspector.changeOrder"),
                cx,
                |app, window, cx| app.open_topology_relay_settings(window, cx),
            )
            .into_any_element()
        });
        let failover_sec = col()
            .gap(px(5.))
            .child(section_head(
                t,
                t.setting("remote.topology.inspector.failover"),
                change_order,
            ))
            .child(chips)
            .child(note(t, t.setting("remote.topology.inspector.failoverNote")));

        // Remote desktop permission on this path.
        let rd_ok = remote_desktop_allowed(&link.via);
        let rd_text = if rd_ok {
            t.setting("remote.topology.inspector.rdYes").to_owned()
        } else {
            t.setting("remote.topology.inspector.rdNo")
                .replace("{{path}}", via_name(t, &link.via))
        };
        let rd_sec = col()
            .gap(px(5.))
            .child(section_head(
                t,
                t.setting("remote.topology.inspector.remoteDesktop"),
                None,
            ))
            .child(
                row()
                    .gap(px(6.))
                    .items_start()
                    .child(icon(
                        if rd_ok { "Tick02Icon" } else { "Cancel01Icon" },
                        15.,
                        if rd_ok {
                            t.c("topo-direct")
                        } else {
                            t.c("shell-muted")
                        },
                    ))
                    .child(note(t, rd_text)),
            );

        col()
            .gap(px(12.))
            .child(head)
            .child(
                col()
                    .gap(px(6.))
                    .child(section_head(
                        t,
                        t.setting("remote.topology.inspector.how"),
                        Some(
                            div()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("shell-faint"))
                                .child(SharedString::from(direction_label(t, topology, link)))
                                .into_any_element(),
                        ),
                    ))
                    .child(chain_card)
                    .child(note(t, how_text(t, link))),
            )
            .child(kv_grid)
            .when(link.rtt.is_none(), |el| {
                el.child(note(t, t.setting("remote.topology.inspector.rttPending")))
            })
            .child(standby_sec)
            .child(failover_sec)
            .child(rd_sec)
            .when_some(report_note, |el, msg| el.child(note(t, msg)))
            .child(actions_block)
    }

    fn render_pool_inspector(
        &self,
        topology: &Topology,
        pool: RelayPool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.topology;
        let mut relays: Vec<&TopoRelay> =
            topology.relays.iter().filter(|r| r.pool == pool).collect();
        relays.sort_by(|a, b| {
            a.rtt
                .unwrap_or(u32::MAX)
                .cmp(&b.rtt.unwrap_or(u32::MAX))
                .then_with(|| a.name.cmp(&b.name))
        });
        let used: Vec<&TopoRelay> = relays
            .iter()
            .copied()
            .filter(|r| {
                topology
                    .links
                    .iter()
                    .any(|l| l.relay_id.as_deref() == Some(r.id.as_str()))
            })
            .collect();
        let idle: Vec<&TopoRelay> = relays
            .iter()
            .copied()
            .filter(|r| {
                !topology
                    .links
                    .iter()
                    .any(|l| l.relay_id.as_deref() == Some(r.id.as_str()))
            })
            .collect();
        let shown_idle = if state.show_all_relays {
            &idle[..]
        } else {
            &idle[..idle.len().min(RELAYS_SHOWN)]
        };

        let back = ghost_btn(
            t,
            "topo-insp-back-pool",
            t.setting("remote.topology.allDetails"),
            cx,
            |app, _, cx| {
                app.live_hosts.topology.selected = None;
                app.live_hosts.topology.details = true;
                cx.notify();
            },
        );
        let count_key = if !t.zh && relays.len() == 1 {
            "remote.topology.meta.relays_one"
        } else {
            "remote.topology.meta.relays_other"
        };
        let count_sub = t
            .setting(count_key)
            .replace("{{count}}", &relays.len().to_string());
        let icon_name = if pool == RelayPool::Own {
            "ServerStack01Icon"
        } else {
            "CloudServerIcon"
        };
        let mut out = col()
            .gap(px(12.))
            .child(row().child(back))
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        row()
                            .size(px(32.))
                            .justify_center()
                            .rounded(px(8.))
                            .bg(t.c(pool.path_kind().token()).opacity(0.14))
                            .child(icon(icon_name, 17., t.c(pool.path_kind().token()))),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui + 0.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(pool.title(t)),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(count_sub)),
                            ),
                    ),
            )
            .child(note(t, pool.rule(t)));

        let relay_row = |idx: usize,
                         prefix: &'static str,
                         r: &TopoRelay,
                         in_use: bool,
                         cx: &mut Context<Self>| {
            let rid = r.id.clone();
            let state_text = relay_state_text(t, r);
            button(t, (prefix, idx), &r.name)
                .w_full()
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(7.))
                .hover(|d| d.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.live_hosts.topology.select(Some(rid.clone()), None);
                    cx.notify();
                }))
                .child(swatch(t, pool.path_kind(), !in_use))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(r.name.clone())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(if r.state == RelayState::Down {
                            t.c("topo-fail")
                        } else {
                            t.c("shell-muted")
                        })
                        .child(SharedString::from(state_text)),
                )
        };

        if !used.is_empty() {
            let mut sec = col().gap(px(4.)).child(section_head(
                t,
                t.setting("remote.topology.inspector.inUse"),
                None,
            ));
            for (idx, r) in used.iter().enumerate() {
                sec = sec.child(relay_row(idx, "topo-pool-used", r, true, cx));
            }
            out = out.child(sec);
        }
        if !idle.is_empty() {
            let title = if shown_idle.len() < idle.len() {
                let key = if !t.zh && shown_idle.len() == 1 {
                    "remote.topology.inspector.fastestOnes_one"
                } else {
                    "remote.topology.inspector.fastestOnes_other"
                };
                t.setting(key)
                    .replace("{{count}}", &shown_idle.len().to_string())
            } else {
                t.setting("remote.topology.inspector.standby").to_owned()
            };
            let mut sec = col().gap(px(4.)).child(section_head(t, &title, None));
            for (idx, r) in shown_idle.iter().enumerate() {
                sec = sec.child(relay_row(idx, "topo-pool-idle", r, false, cx));
            }
            if shown_idle.len() < idle.len() {
                let key = if !t.zh && idle.len() == 1 {
                    "remote.topology.inspector.allRelays_one"
                } else {
                    "remote.topology.inspector.allRelays_other"
                };
                let label = t.setting(key).replace("{{count}}", &idle.len().to_string());
                sec = sec.child(ghost_btn(
                    t,
                    "topo-pool-all-relays",
                    &label,
                    cx,
                    |app, _, cx| {
                        app.live_hosts.topology.show_all_relays = true;
                        cx.notify();
                    },
                ));
            }
            out = out.child(sec);
        }

        out.child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(secondary_btn(
                    t,
                    "topo-pool-test",
                    t.setting("remote.topology.inspector.test"),
                    Some("DashboardSpeed01Icon"),
                    cx,
                    |app, _, cx| app.test_topology_all(cx),
                ))
                .child(secondary_btn(
                    t,
                    "topo-pool-open-settings",
                    t.setting("remote.topology.inspector.openRelay"),
                    None,
                    cx,
                    |app, window, cx| app.open_topology_relay_settings(window, cx),
                )),
        )
    }

    fn render_relay_inspector(
        &self,
        topology: &Topology,
        relay: &TopoRelay,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let pool_id = relay.pool.node_id().to_owned();
        let back = ghost_btn(
            t,
            "topo-insp-back-relay",
            relay.pool.title(t),
            cx,
            move |app, _, cx| {
                app.live_hosts.topology.select(Some(pool_id.clone()), None);
                cx.notify();
            },
        );
        let through: Vec<&TopoLink> = topology
            .links
            .iter()
            .filter(|l| l.relay_id.as_deref() == Some(relay.id.as_str()))
            .collect();
        let standby: Vec<&TopoLink> = topology
            .links
            .iter()
            .filter(|l| {
                l.standby.as_ref().and_then(|s| s.relay_id.as_deref()) == Some(relay.id.as_str())
            })
            .collect();
        let signals: Vec<&TopoLink> = topology
            .links
            .iter()
            .filter(|l| l.signal_relay_id.as_deref() == Some(relay.id.as_str()))
            .collect();

        let pill_tone = match relay.state {
            RelayState::Down => PillTone::Warning,
            RelayState::Connected => PillTone::Success,
            _ => PillTone::Neutral,
        };
        let accent = t.c(relay.pool.path_kind().token());
        let icon_name = if relay.pool == RelayPool::Own {
            "ServerStack01Icon"
        } else {
            "CloudServerIcon"
        };
        let rtt_val = relay
            .rtt
            .map(|ms| {
                t.setting("remote.topology.ms")
                    .replace("{{ms}}", &ms.to_string())
            })
            .unwrap_or_else(|| "—".to_owned());

        let name_of = |id: &str| {
            topology
                .end(id)
                .map(|e| e.name.as_str())
                .unwrap_or_default()
        };
        let mut through_sec = col().gap(px(5.)).child(section_head(
            t,
            t.setting("remote.topology.inspector.throughIt"),
            None,
        ));
        if through.is_empty() && standby.is_empty() && signals.is_empty() {
            through_sec =
                through_sec.child(note(t, t.setting("remote.topology.inspector.relayIdle")));
        } else {
            for link in &through {
                let text = format!("{} → {}", name_of(&link.from), name_of(&link.to));
                let rtt = rtt_text(t, link).unwrap_or_default();
                through_sec = through_sec.child(
                    row()
                        .gap(px(8.))
                        .child(swatch(t, relay.pool.path_kind(), false))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(text)),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(rtt)),
                        ),
                );
            }
            for link in &signals {
                let text = t
                    .setting("remote.topology.inspector.signalOf")
                    .replace("{{name}}", name_of(&link.from));
                through_sec = through_sec.child(
                    row()
                        .gap(px(8.))
                        .child(swatch(t, relay.pool.path_kind(), true))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(text)),
                        ),
                );
            }
            for link in &standby {
                let text = format!("{} → {}", name_of(&link.from), name_of(&link.to));
                through_sec = through_sec.child(
                    row()
                        .gap(px(8.))
                        .child(swatch(t, relay.pool.path_kind(), true))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(text)),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("shell-faint"))
                                .child(t.setting("remote.topology.standby")),
                        ),
                );
            }
        }

        col()
            .gap(px(12.))
            .child(row().child(back))
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        row()
                            .size(px(32.))
                            .justify_center()
                            .rounded(px(8.))
                            .bg(accent.opacity(0.14))
                            .child(icon(icon_name, 17., accent)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui + 0.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(relay.name.clone())),
                            )
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(relay.pool.title(t)),
                            ),
                    )
                    .child(status_pill(t, pill_tone, relay.state.label(t))),
            )
            .child(
                col()
                    .gap(px(6.))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(kv_cell(
                                t,
                                t.setting("remote.topology.inspector.fromHere"),
                                rtt_val,
                                Some(accent),
                            ))
                            .child(kv_cell(
                                t,
                                t.setting("remote.topology.inspector.through"),
                                through.len().to_string(),
                                None,
                            )),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(kv_cell(
                                t,
                                t.setting("remote.topology.inspector.signedIn"),
                                relay.signed_in.len().to_string(),
                                None,
                            ))
                            .child(kv_cell(
                                t,
                                t.setting("remote.topology.inspector.signIn"),
                                relay.pool.sign_in_label(t).to_owned(),
                                None,
                            )),
                    ),
            )
            .child(through_sec)
            .child(
                col()
                    .gap(px(5.))
                    .child(section_head(
                        t,
                        t.setting("remote.topology.inspector.rules"),
                        None,
                    ))
                    .child(note(t, relay.pool.rule(t))),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(secondary_btn(
                        t,
                        "topo-relay-test",
                        t.setting("remote.topology.inspector.test"),
                        Some("DashboardSpeed01Icon"),
                        cx,
                        |app, _, cx| app.test_topology_all(cx),
                    ))
                    .child(secondary_btn(
                        t,
                        "topo-relay-open-settings",
                        t.setting("remote.topology.inspector.openRelay"),
                        None,
                        cx,
                        |app, window, cx| app.open_topology_relay_settings(window, cx),
                    )),
            )
    }
}
