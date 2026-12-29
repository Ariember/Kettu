use gpui::{Context, Div, FontWeight, div, prelude::*, px};
use serde_json::json;

use super::{Mode, Relay, Routes};
use crate::{
    Workbench,
    hosts_live::{HostItem, Snapshot, via_label, view::button},
    settings::controls::{
        PillTone, card, group_head, secondary_btn, segmented_enabled, setting_block_row,
        setting_row, status_pill,
    },
    ui::{Theme, col, icon, row, test_target},
};

fn note(t: Theme, label: impl Into<String>) -> Div {
    div()
        .min_w_0()
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(t.c("text-secondary"))
        .child(label.into())
}

impl Relay {
    pub(super) fn label(&self, t: Theme) -> String {
        match self.kind.as_str() {
            "community" => t.setting("hosts.page.channelCommunity").to_owned(),
            "official" => t.setting("hosts.page.channelOfficialPro").to_owned(),
            _ => t
                .setting(if self.pinned {
                    "hosts.page.channelOwnPinned"
                } else {
                    "hosts.page.channelOwn"
                })
                .replace(
                    "{{host}}",
                    self.name
                        .as_deref()
                        .unwrap_or_else(|| t.setting("remote.relay.combo.selfHostedBadge")),
                ),
        }
    }
}

impl Routes {
    pub(in crate::hosts_live) fn active_route(&self, t: Theme) -> String {
        let mut label = if self.kind == "offline" {
            t.setting("hosts.page.notConnected").to_owned()
        } else if let Some(leg) = self.chain.iter().find(|entry| entry.active) {
            leg.label(t)
        } else {
            via_label(t, &self.kind)
        };
        if let Some(ms) = self.rtt {
            label.push_str(&format!(" · {ms} ms"));
        }
        if self.failover
            && let Some(first) = self.chain.first()
        {
            label.push_str(" · ");
            label.push_str(
                &t.setting("hosts.page.failoverFrom")
                    .replace("{{primary}}", &first.label(t)),
            );
        }
        label
    }

    fn rd_path(&self, t: Theme) -> (String, bool) {
        let names = self
            .chain
            .iter()
            .filter(|leg| leg.desktop)
            .map(|leg| leg.label(t))
            .collect::<Vec<_>>();
        let community = self.chain.iter().any(|leg| leg.kind == "community");
        let key = match (names.is_empty(), community) {
            (true, true) => "hosts.page.rdPath.directOnlySkipCommunity",
            (true, false) => "hosts.page.rdPath.directOnly",
            (false, true) => "hosts.page.rdPath.withFallbackSkipCommunity",
            (false, false) => "hosts.page.rdPath.withFallback",
        };
        (
            t.setting(key).replace("{{relays}}", &names.join(" → ")),
            !names.is_empty(),
        )
    }
}

impl Workbench {
    pub(in crate::hosts_live) fn client_relay_summary(
        &self,
        s: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let first = s.relay_nodes.first()?;
        let t = self.theme;
        let preferred = s.relay_nodes.iter().find(|n| n.preferred);
        let active = preferred.unwrap_or(first);
        let region = active.label(t);
        let (title, mut badge) = if preferred.is_some() {
            (region, t.setting("hosts.relayNodes.manualMode").to_owned())
        } else {
            (
                t.setting("hosts.relayNodes.auto.summaryTitle").to_owned(),
                region,
            )
        };
        if let Some(ms) = active.rtt {
            badge.push_str(" · ");
            badge.push_str(
                &t.setting("remote.relay.rtt")
                    .replace("{{ms}}", &ms.to_string()),
            );
        }
        let tone = if preferred.is_none() || active.active {
            PillTone::Success
        } else {
            PillTone::Accent
        };
        let label = t.setting("hosts.relayNodes.changeRegion");
        let choose = secondary_btn(
            t,
            "relay-nodes-select",
            label,
            None,
            cx,
            |app, window, cx| {
                app.open_route_dialog(None, window, cx);
            },
        );
        let controls = row()
            .gap(px(6.))
            .flex_wrap()
            .child(self.measure_relay_nodes(s.revision, false, cx))
            .child(test_target(row(), "choose-client-relay").child(choose));
        let detail = row()
            .flex_1()
            .min_w_0()
            .gap(px(12.))
            .child(
                row()
                    .flex_shrink_0()
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(6.))
                    .bg(t.c("info-tint"))
                    .child(icon("CloudIcon", 18., t.c("shell-strong"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(title.clone()),
                            )
                            .child(status_pill(t, tone, &badge)),
                    )
                    .child(note(t, t.setting("hosts.relayNodes.description")))
                    .when(s.relay_preference_unavailable, |el| {
                        el.child(note(t, t.setting("hosts.relayNodes.unavailableNote")))
                    }),
            );
        let state = self.settings.row_state();
        let line = row()
            .id("remote-relay-nodes")
            .when(state.narrow, |el| {
                el.flex_col()
                    .items_start()
                    .py(px(12.))
                    .px(px(14.))
                    .gap(px(10.))
            })
            .when(!state.narrow, |el| {
                el.min_h(px(60.))
                    .py(px(10.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(24.))
            })
            .child(detail.when(state.narrow, |el| el.w_full()))
            .child(controls);
        Some(
            col()
                .child(group_head(
                    t,
                    t.setting("hosts.relayNodes.group"),
                    None,
                    None,
                    None,
                ))
                .child(card(t, false).child(state.apply(
                    line,
                    "remote-relay-nodes",
                    t,
                    true,
                    &title,
                )))
                .child(note(t, t.setting("hosts.relayNodes.note")).mt(px(10.))),
        )
    }

    pub(in crate::hosts_live) fn computer_connection(
        &self,
        mut group: Div,
        host: &HostItem,
        target: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        if host.is_ssh {
            return group.child(setting_row(
                t,
                "host-target",
                rows,
                false,
                t.setting("hosts.page.sshTarget"),
                Some(target),
                div(),
            ));
        }
        let Some(s) = &self.live_hosts.snapshot else {
            return group;
        };
        let revision = s.revision;
        let busy = self.live_hosts.is_busy();
        if let Some(routes) = &host.routes {
            let (desc, ready) = routes.rd_path(t);
            let badge = if ready {
                status_pill(
                    t,
                    PillTone::Success,
                    t.setting("hosts.page.rdPath.badgeRelayReady"),
                )
            } else {
                status_pill(
                    t,
                    PillTone::Neutral,
                    t.setting("hosts.page.rdPath.badgeDirectP2p"),
                )
            };
            group = group.child(setting_row(
                t,
                "host-desktop-path",
                rows,
                false,
                t.setting("hosts.page.rdPath.name"),
                Some(&desc),
                badge,
            ));
            if routes.chain.len() > 1 {
                let default = routes
                    .chain
                    .iter()
                    .position(|item| item.preferred)
                    .unwrap_or(0);
                let choices = segmented_enabled(
                    t,
                    "host-relay-mode",
                    routes.mode,
                    &[
                        (Mode::Follow, t.setting("hosts.page.relayPreference.follow")),
                        (Mode::Auto, t.setting("hosts.page.relayPreference.auto")),
                        (Mode::Prefer, t.setting("hosts.page.relayPreference.prefer")),
                    ],
                    !busy,
                    cx,
                    move |app, mode, _, cx| {
                        let choice = match mode {
                            Mode::Follow => json!("follow"),
                            Mode::Auto => json!("auto"),
                            Mode::Prefer => json!(default),
                        };
                        app.set_route_mode(revision, choice, cx);
                    },
                );
                let mut content = col().gap(px(8.));
                if routes.mode == Mode::Prefer {
                    for (i, entry) in routes.chain.iter().enumerate() {
                        let text = entry.label(t);
                        let btn = button(t, ("host-prefer", i), &text)
                            .w_full()
                            .gap(px(10.))
                            .rounded(px(7.))
                            .p(px(10.))
                            .when(entry.preferred, |el| el.bg(t.c("shell-accent-soft")))
                            .when(!busy, |el| {
                                el.hover(|el| el.bg(t.c("shell-hover")))
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        app.set_route_mode(revision, json!(i), cx)
                                    }))
                            })
                            .when_some(entry.rank, |el, rank| el.child(note(t, format!("#{rank}"))))
                            .child(div().flex_1().min_w_0().truncate().child(text))
                            .when_some(entry.rtt, |el, ms| el.child(note(t, format!("{ms} ms"))))
                            .when(entry.preferred, |el| {
                                el.child(icon("Tick02Icon", 16., t.c("shell-ink")))
                            });
                        content = content.child(btn);
                    }
                }
                let explanation = t
                    .setting(match routes.mode {
                        Mode::Follow => "hosts.page.relayPreference.noteFollow",
                        Mode::Auto => "hosts.page.relayPreference.noteAuto",
                        Mode::Prefer => "hosts.page.relayPreference.notePrefer",
                    })
                    .replace("{{name}}", &host.name)
                    .replace("{{target}}", &routes.chain[default].label(t));
                group = group.child(setting_block_row(
                    t,
                    ("host-relay-preference", rows, false),
                    (
                        t.setting("hosts.page.relayPreference.name"),
                        Some(t.setting("hosts.page.relayPreference.descriptionMulti")),
                    ),
                    Some(choices.into_any_element()),
                    content.child(note(t, explanation)),
                ));
            }
        }
        let target_id = host.id.clone();
        let locked = busy
            || self.live_hosts.pairing_in_flight()
            || !host.can_update_relay()
            || s.identity.key_failed;
        let update = secondary_btn(
            t,
            "update-host-relay",
            t.setting("hosts.page.updateRelay.button"),
            None,
            cx,
            move |app, window, cx| {
                if !locked {
                    app.open_host_relay_update(&target_id, window, cx)
                }
            },
        )
        .when(locked, |el| el.opacity(0.5).cursor_default());
        let update = test_target(row(), "host-update-relay").child(update);
        if let Some(routes) = host
            .routes
            .as_ref()
            .filter(|routes| !routes.chain.is_empty())
        {
            let mut pills = row().gap(px(6.)).flex_wrap();
            for leg in &routes.chain {
                let tone = if leg.active {
                    PillTone::Success
                } else {
                    PillTone::Neutral
                };
                pills = pills.child(status_pill(t, tone, &leg.label(t)));
            }
            group = group.child(setting_block_row(
                t,
                ("host-relays", rows, false),
                (t.setting("hosts.page.relay"), None),
                Some(update.into_any_element()),
                pills,
            ));
        } else {
            group = group.child(setting_row(
                t,
                "host-relays",
                rows,
                false,
                t.setting("hosts.page.relay"),
                Some(t.setting("hosts.via.noRelay")),
                update,
            ));
        }
        let id = host.id.clone();
        let disabled = busy || host.is_removed();
        let edit = secondary_btn(
            t,
            "edit-host-addresses",
            t.setting("hosts.page.edit"),
            None,
            cx,
            move |app, window, cx| {
                if !disabled {
                    app.edit_addresses(&id, window, cx)
                }
            },
        )
        .when(disabled, |el| el.opacity(0.5).cursor_default());
        group = group.child(setting_row(
            t,
            "host-target",
            rows,
            false,
            t.setting("hosts.page.addresses"),
            Some(target),
            test_target(row(), "edit-host-addresses").child(edit),
        ));
        if !host.version.is_empty() {
            group = group.child(setting_row(
                t,
                "computer-version",
                rows,
                false,
                t.setting("hosts.page.kettu.name"),
                None,
                note(t, host.version.clone()).font_weight(FontWeight::MEDIUM),
            ));
        }
        group
    }
}
