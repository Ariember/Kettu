//! Per-computer routes are outgoing choices. Never change the relay pools this device hosts.
use gpui::{Context, Div, FontWeight, Role, div, prelude::*, px};
use serde_json::{Value, json};

use super::{Mode, Routes};
use crate::{
    Workbench,
    hosts_live::{HostItem, Snapshot, platform_icon, view::button},
    settings::{
        SectionId,
        controls::{PillTone, card, secondary_btn, setting_row, status_pill},
    },
    ui::{Theme, col, icon, row},
};

fn eligible(host: &HostItem) -> bool {
    host.can_update_relay()
}

fn multiple(host: &HostItem) -> Option<&Routes> {
    host.routes
        .as_ref()
        .filter(|r| eligible(host) && r.chain.len() > 1)
}

fn counts(hosts: &[HostItem]) -> (usize, usize, usize) {
    let total = hosts.iter().filter(|host| eligible(host)).count();
    let routes = hosts.iter().filter_map(multiple);
    let count = routes.clone().count();
    let customized = routes.filter(|r| r.mode != Mode::Follow).count();
    (total, count, customized)
}

fn summary(t: Theme, hosts: &[HostItem]) -> String {
    let (total, count, customized) = counts(hosts);
    let key = match (total, count, customized) {
        (0, _, _) => "remote.relay.overrides.none",
        (_, 0, _) => "remote.relay.overrides.singleRoute",
        (_, 1, 0) => "remote.relay.overrides.allFollowSingle",
        (_, 1, _) => "remote.relay.overrides.customizedSingle",
        (_, _, 0) => "remote.relay.overrides.allFollow_other",
        _ => "remote.relay.overrides.customized",
    };
    t.setting(key)
        .replace("{{total}}", &count.to_string())
        .replace(
            "{{count}}",
            &if customized > 0 { customized } else { count }.to_string(),
        )
}

fn radio(t: Theme, selected: bool) -> Div {
    row()
        .size(px(16.))
        .flex_shrink_0()
        .rounded_full()
        .justify_center()
        .border_1()
        .border_color(t.c(if selected {
            "control-on"
        } else {
            "border-default"
        }))
        .when(selected, |d| {
            d.bg(t.c("control-on"))
                .child(icon("Tick02Icon", 12., t.c("primary-foreground")))
        })
}

fn detail(t: Theme, s: impl Into<String>) -> Div {
    div()
        .min_w_0()
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 1.))
        .line_height(px(17.))
        .child(s.into())
}

impl Workbench {
    pub(in crate::hosts_live) fn relay_overrides_row(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let mut control = row();
        let description = if let Some(s) = self.live_hosts.snapshot.as_ref() {
            let (_, count, _) = counts(&s.hosts);
            if count > 0 {
                let label = t
                    .setting(if count == 1 && !t.zh {
                        "remote.relay.overrides.manage_one"
                    } else {
                        "remote.relay.overrides.manage_other"
                    })
                    .replace("{{count}}", &count.to_string());
                control = control.child(secondary_btn(
                    t,
                    "manage-relay-overrides",
                    &label,
                    Some("ArrowRight01Icon"),
                    cx,
                    |app, window, cx| {
                        if app.settings.section != SectionId::Remote
                            || app.settings.host_scope.is_some()
                            || app.live_hosts.route_dialog.is_some()
                        {
                            return;
                        }
                        app.open_route_dialog(None, window, cx);
                        if let Some(d) = app.live_hosts.route_dialog.as_mut() {
                            d.overrides = true;
                        }
                    },
                ));
            }
            summary(t, &s.hosts)
        } else if self.live_hosts.failed {
            control = control.child(secondary_btn(
                t,
                "retry-override-hosts",
                t.tr("Retry", "重试"),
                None,
                cx,
                |app, _, cx| app.refresh_live_hosts(cx),
            ));
            t.tr(
                "Could not read the paired computers.",
                "无法读取已配对的电脑。",
            )
            .to_owned()
        } else {
            t.tr("Reading paired computers…", "正在读取已配对的电脑…")
                .to_owned()
        };
        setting_row(
            t,
            "remote-relay-overrides",
            self.settings.row_state(),
            false,
            t.setting("remote.relay.overrides.name"),
            Some(&description),
            control,
        )
    }

    fn set_relay_override(
        &mut self,
        id: &str,
        revision: u64,
        selection: Value,
        cx: &mut Context<Self>,
    ) {
        if !self
            .live_hosts
            .route_dialog
            .as_ref()
            .is_some_and(|d| d.overrides)
            || self.settings.section != SectionId::Remote
        {
            return;
        }
        let Some(s) = self.live_hosts.snapshot.as_ref() else {
            return;
        };
        if s.revision != revision || s.host(id).and_then(multiple).is_none() {
            self.live_hosts.record_error("conflict".into());
            cx.notify();
            return;
        }
        self.send_route_change(json!({"action":"hostRoute","hostId":id,"selection":selection,"expectedRevision":revision}),false,cx);
    }

    pub(super) fn relay_override_groups(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut body = col().gap(px(8.));
        let mut count = 0;
        for (index, host) in s.hosts.iter().enumerate() {
            let Some(routes) = multiple(host) else {
                continue;
            };
            count += 1;
            body = body.child(self.relay_override_group(host, routes, index, s.revision, cx));
        }
        if count == 0 {
            body.child(detail(t, summary(t, &s.hosts)))
        } else {
            body
        }
    }

    fn relay_override_group(
        &self,
        host: &HostItem,
        routes: &Routes,
        index: usize,
        revision: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_hosts.is_busy();
        let preferred = routes.chain.iter().position(|r| r.preferred);
        let title = t.setting("hosts.page.relayPreference.name");
        let mut panel = col()
            .id(("relay-overrides-host", index))
            .role(Role::RadioGroup)
            .aria_label(format!("{} · {title}", host.name))
            .gap(px(5.))
            .p(px(12.))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon(platform_icon(&host.platform), 18., t.c("shell-muted")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(host.name.clone()),
                    )
                    .child(detail(t, routes.active_route(t)).truncate()),
            );
        let modes = [
            (
                Mode::Follow,
                "hosts.page.relayPreference.follow",
                "hosts.page.relayPreference.noteFollow",
            ),
            (
                Mode::Auto,
                "hosts.page.relayPreference.auto",
                "hosts.page.relayPreference.noteAuto",
            ),
            (
                Mode::Prefer,
                "hosts.page.relayPreference.prefer",
                if routes.mode == Mode::Prefer && preferred.is_some() {
                    "hosts.page.relayPreference.notePrefer"
                } else {
                    "hosts.page.relayPreference.notePreferGeneric"
                },
            ),
        ];
        for (n, (mode, key, hint)) in modes.into_iter().enumerate() {
            let checked = routes.mode == mode;
            let label = t.setting(key);
            let desc = t.setting(hint).replace("{{name}}", &host.name).replace(
                "{{target}}",
                &preferred
                    .map(|i| routes.chain[i].label(t))
                    .unwrap_or_default(),
            );
            let id = host.id.clone();
            let choice = button(t, ("relay-choice", n), label)
                .role(Role::RadioButton)
                .aria_selected(checked)
                .gap(px(10.))
                .w_full()
                .rounded(px(8.))
                .p(px(8.))
                .child(radio(t, checked))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(3.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(label))
                        .child(detail(t, desc)),
                )
                .when(busy, |el| el.opacity(0.55).cursor_default().tab_stop(false))
                .when(!busy && !checked, |el| {
                    el.hover(|s| s.bg(t.c("shell-hover"))).on_click(cx.listener(
                        move |app, _, _, cx| {
                            let selection = match mode {
                                Mode::Follow => json!("follow"),
                                Mode::Auto => json!("auto"),
                                Mode::Prefer => json!(preferred.unwrap_or(0)),
                            };
                            app.set_relay_override(&id, revision, selection, cx);
                        },
                    ))
                });
            panel = panel.child(choice);
        }
        if routes.mode == Mode::Prefer {
            let mut choices = col()
                .id("relay-options")
                .ml(px(20.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .role(Role::RadioGroup)
                .aria_label(t.setting("hosts.page.relayPreference.preferList"));
            for (i, entry) in routes.chain.iter().enumerate() {
                let id = host.id.clone();
                let name = entry.label(t);
                let (badge, sub) = match entry.kind.as_str() {
                    "official" => (
                        "remote.relay.combo.proBadge",
                        t.setting("remote.relay.combo.supportsRd"),
                    ),
                    "community" => (
                        "remote.relay.combo.freeBadge",
                        t.setting("hosts.page.rdPath.communitySkippedShort"),
                    ),
                    _ => (
                        "remote.relay.combo.selfHostedBadge",
                        if entry.pinned {
                            t.setting("remote.relay.own.state.pinned")
                        } else {
                            entry.name.as_deref().unwrap_or_default()
                        },
                    ),
                };
                let right = entry
                    .rtt
                    .map(|ms| {
                        t.setting("remote.relay.rtt")
                            .replace("{{ms}}", &ms.to_string())
                    })
                    .or_else(|| {
                        entry
                            .active
                            .then(|| t.setting("hosts.relayNodes.state.inUse").to_owned())
                    });
                choices = choices.child(
                    button(t, ("relay-node", i), &name)
                        .role(Role::RadioButton)
                        .aria_selected(entry.preferred)
                        .w_full()
                        .p(px(8.))
                        .gap(px(8.))
                        .rounded(px(8.))
                        .child(radio(t, entry.preferred))
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(div().min_w_0().truncate().child(name))
                                        .child(status_pill(
                                            t,
                                            if entry.kind == "official" {
                                                PillTone::Accent
                                            } else {
                                                PillTone::Neutral
                                            },
                                            t.setting(badge),
                                        )),
                                )
                                .when(!sub.is_empty(), |el| el.child(detail(t, sub).truncate())),
                        )
                        .when_some(right, |el, text| {
                            el.child(status_pill(
                                t,
                                if entry.active {
                                    PillTone::Success
                                } else {
                                    PillTone::Neutral
                                },
                                &text,
                            ))
                        })
                        .when(busy, |el| el.opacity(0.55).cursor_default().tab_stop(false))
                        .when(!busy && !entry.preferred, |el| {
                            el.hover(|s| s.bg(t.c("shell-hover"))).on_click(cx.listener(
                                move |app, _, _, cx| {
                                    app.set_relay_override(&id, revision, json!(i), cx);
                                },
                            ))
                        }),
                );
            }
            panel = panel.child(choices);
        }
        card(t, false).mt(px(0.)).child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_eligible_paired_multi_relay_computers() {
        let mut hosts = Vec::new();
        for (i, mode) in ["follow", "auto", "prefer", "auto", "auto", "auto"]
            .into_iter()
            .enumerate()
        {
            let relay = json!({"kind":"official","active":false,"preferred":false,"pinned":false,"desktop":true});
            hosts.push(serde_json::from_value::<HostItem>(json!({
                "id":i.to_string(),"name":"Test","platform":"linux","state":"offline","online":false,
                "isSsh":i==3,"stopReason":if i==4 {Some("other_account")} else {None},
                "routes":{"kind":"offline","failover":false,"mode":mode,"chain":vec![relay;if i==5 {1} else {2}]}
            })).unwrap());
        }
        assert_eq!(counts(&hosts), (4, 3, 2));
    }
}
