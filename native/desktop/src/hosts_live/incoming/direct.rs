//! Local direct addresses are public endpoints only. Pairing material stays on the host.
use gpui::{
    AppContext as _, ClipboardItem, Context, Div, Focusable, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::json;
use std::net::{Ipv4Addr, Ipv6Addr};

use super::{
    FailReason, HostState, ListenTarget, PendingKind, Snapshot, State, direct_failure_message,
    parse_optional_port, view::description,
};
use crate::{
    Workbench,
    hosts_live::view::{button, styled_input},
    settings::controls::{
        PillTone, RowState, card, group_head, secondary_btn, segmented, setting_block_row,
        setting_row, status_pill, switch_btn,
    },
    ui::{Theme, col, icon, row},
};

const MAX_OWN: usize = 10;
const MAX_LISTEN_TARGETS: usize = 16;

// Match the host's parseAddress, including leading zeros in the port and
// numeric labels, which are ambiguous with short IPv4 literals in URLs.
pub(in crate::hosts_live) fn direct_address(raw: &str) -> Option<String> {
    let (literal, port) = raw.trim().rsplit_once(':')?;
    if port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port.parse::<u16>().ok().filter(|p| *p > 0)?;
    let host = literal
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(literal);
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if host.contains(':') {
        return (host != literal && host.parse::<Ipv6Addr>().is_ok())
            .then(|| format!("[{host}]:{port}"));
    }
    let valid_name = host.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) && !host.rsplit('.').next()?.bytes().all(|b| b.is_ascii_digit());
    (valid_name || host.parse::<Ipv4Addr>().is_ok()).then(|| format!("{host}:{port}"))
}

impl State {
    pub(super) fn sync_address_input(
        &mut self,
        t: Theme,
        window: &mut Window,
        cx: &mut Context<Workbench>,
        saved: &Option<PendingKind>,
    ) {
        if let Some(input) = &self.address_input {
            if let Some(PendingKind::AddAddress(raw)) = saved
                && input.read(cx).value().as_str() == raw
                && !input.read(cx).is_composing()
                && direct_address(raw).is_some_and(|s| {
                    self.snapshot
                        .as_ref()
                        .is_some_and(|host| host.own_addresses.contains(&s))
                })
            {
                input.update(cx, |v, cx| v.clean(window, cx));
            }
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.setting("remote.direct.own.placeholder"))
                .validate(|s, _| s.len() <= 300 && !s.contains(char::is_control))
        });
        self.subscriptions.push(cx.subscribe_in(
            &input,
            window,
            |app, ent, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    app.live_hosts.incoming.address_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !ent.read(cx).is_composing() => {
                    app.add_hosting_address(window, cx)
                }
                _ => {}
            },
        ));
        self.address_input = Some(input);
    }
}

fn web_switch_state(s: &Snapshot) -> (bool, bool) {
    let checked = s.direct_enabled && s.web_enabled;
    let interactive = s.direct_enabled && (s.web_available || checked) && !s.web_error;
    (checked, interactive)
}

fn listen_addr_state(iface_picked: bool, addr_picked: bool, busy: bool) -> (bool, bool) {
    let selected = iface_picked || addr_picked;
    let interactive = !busy && !iface_picked;
    (selected, interactive)
}

impl Workbench {
    pub(crate) fn cancel_hosting_port(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_hosts.incoming;
        let Some(input) = &state.port_input else {
            return false;
        };
        if !input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        if !input.read(cx).is_composing() {
            state.port_error = false;
            let old = state
                .snapshot
                .as_ref()
                .and_then(|s| s.configured_port)
                .map(|n| n.to_string())
                .unwrap_or_default();
            input.update(cx, |v, cx| v.set_value(old, window, cx));
            self.focus.focus(window, cx);
        }
        true
    }

    pub(super) fn save_hosting_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay != Some(crate::actions::Overlay::Settings)
            || self.settings.section != crate::settings::SectionId::Remote
            || self.settings.subpage.is_some()
        {
            return;
        }
        let state = &mut self.live_hosts.incoming;
        let (Some(input), Some(s)) = (&state.port_input, &state.snapshot) else {
            return;
        };
        if input.read(cx).is_composing() || state.is_busy() || !s.enabled {
            return;
        }
        let Ok(next) = parse_optional_port(&input.read(cx).value()) else {
            state.port_error = true;
            cx.notify();
            return;
        };
        state.port_error = false;
        let old = s.configured_port;
        let shown = old.map(|n| n.to_string()).unwrap_or_default();
        if input.read(cx).value().as_str() != shown {
            input.update(cx, |v, cx| v.set_value(shown, window, cx));
        }
        let Some(port) = next.filter(|p| Some(*p) != old) else {
            return;
        };
        let t = self.theme;
        self.settings.request_confirmation(
            t.setting("remote.direct.port.confirmTitle")
                .replace("{{port}}", &port.to_string()),
            t.setting("remote.direct.port.confirmBody"),
            t.setting("remote.direct.port.confirm"),
            window,
            cx,
            move |this, window, cx| {
                let state = &mut this.live_hosts.incoming;
                if state.is_busy()
                    || !state
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.enabled && s.configured_port == old)
                {
                    state.record_error("conflict".into());
                    cx.notify();
                    return;
                }
                if this.live.is_none()
                    && let Some(input) = &state.port_input
                {
                    input.update(cx, |v, cx| v.set_value(port.to_string(), window, cx));
                }
                this.configure_hosting("port", json!(port), None, cx);
            },
        );
    }

    fn add_hosting_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let state = &mut self.live_hosts.incoming;
        let (Some(input), Some(s)) = (state.address_input.clone(), &state.snapshot) else {
            return;
        };
        if state.is_busy()
            || input.read(cx).is_composing()
            || !s.enabled
            || s.own_addresses.len() >= MAX_OWN
        {
            return;
        }
        let Some(address) = direct_address(&input.read(cx).value()) else {
            state.address_error = Some(t.setting("remote.direct.own.invalid"));
            cx.notify();
            return;
        };
        if s.own_addresses
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&address))
        {
            state.address_error = Some(t.setting("remote.direct.own.repeat"));
            cx.notify();
            return;
        }
        state.address_error = None;
        self.configure_hosting("addAddress", json!(address), None, cx);
        if self.live.is_none() {
            input.update(cx, |v, cx| v.clean(window, cx));
        }
    }

    pub(super) fn render_direct(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let rows = self.settings.row_state();
        let free = s.relay.pools.iter().any(|p| {
            p.enabled
                && (p.slot.starts_with("own:")
                    || (s.cloud && !matches!(p.state.as_str(), "off" | "unavailable" | "upgrade")))
        });
        let on = s.direct_enabled;
        let toggle = switch_btn(
            t,
            "hosting-direct",
            on,
            state.is_busy() || (!free && on),
            cx,
            move |this, _, cx| this.configure_hosting("direct", json!(!on), None, cx),
        )
        .aria_label(t.setting("remote.direct.name"));
        let note = if free {
            t.setting("remote.direct.descriptionFree")
        } else {
            t.setting("remote.direct.description")
        };
        let mut list = card(t, false).child(setting_row(
            t,
            "remote-direct",
            RowState {
                narrow: false,
                ..rows
            },
            true,
            t.setting("remote.direct.name"),
            Some(note),
            toggle,
        ));
        let (web, available) = web_switch_state(s);
        let web_note = if s.web_error {
            t.tr(
                "Could not read this computer's web access preference.",
                "无法读取本机网页端访问设置。",
            )
        } else if !s.web_available {
            t.tr(
                "The web client is not included in this build.",
                "当前版本未安装网页客户端。",
            )
        } else {
            t.setting("remote.direct.web.description")
        };
        let revision = s.revision;
        list = list.child(setting_row(
            t,
            "remote-direct-web",
            RowState {
                narrow: false,
                ..rows
            },
            false,
            t.setting("remote.direct.web.name"),
            Some(web_note),
            switch_btn(
                t,
                "hosting-web",
                web,
                state.is_busy() || !available,
                cx,
                move |this, _, cx| {
                    this.request_hosting(
                        json!({
                            "action": "directWeb",
                            "enabled": !web,
                            "revision": revision,
                            "confirmed": true,
                        }),
                        PendingKind::Mutation(None),
                        cx,
                    );
                },
            )
            .aria_label(t.setting("remote.direct.web.name")),
        ));
        if let Some(input) = &state.port_input {
            let mut controls = row().gap(px(8.)).child(
                styled_input(t, input, true, state.port_error)
                    .w(px(96.))
                    .h(px(30.))
                    .id("hosting-port-field")
                    .aria_label(t.setting("remote.direct.port.name")),
            );
            if s.state == HostState::Failed && !state.is_busy() {
                controls = controls.child(secondary_btn(
                    t,
                    "hosting-port-retry",
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    |app, _, cx| app.configure_hosting("direct", json!(true), None, cx),
                ));
            }
            list = list.child(setting_row(
                t,
                "remote-direct-port",
                rows,
                false,
                t.setting("remote.direct.port.name"),
                Some(t.setting("remote.direct.port.description")),
                controls,
            ));
            let error = if state.port_error {
                Some(t.setting("remote.direct.port.invalid").to_string())
            } else if s.state == HostState::Failed {
                Some(direct_failure_message(t, s))
            } else {
                None
            };
            if let Some(error) = error {
                list = list.child(
                    description(t, error)
                        .px(px(16.))
                        .pb(px(10.))
                        .text_color(t.c("danger")),
                );
            }
        }
        if on {
            list = list.child(self.render_listen_row(s, rows, cx));
        }
        let found = s
            .addresses
            .iter()
            .filter(|a| {
                !s.own_addresses
                    .iter()
                    .any(|own| own.eq_ignore_ascii_case(a))
            })
            .collect::<Vec<_>>();
        let detected = if s.state != HostState::Listening {
            description(t, t.setting("remote.direct.found.notListening"))
        } else if found.is_empty() {
            description(t, t.setting("remote.direct.found.none"))
        } else {
            self.addresses_list(found.into_iter(), false, cx)
        };
        list = list.child(setting_block_row(
            t,
            ("remote-direct-found", rows, false),
            (
                t.setting("remote.direct.found.name"),
                Some(t.setting("remote.direct.found.description")),
            ),
            None,
            detected,
        ));
        let mut own = col().gap(px(8.)).w_full();
        if !s.own_addresses.is_empty() {
            own = own.child(self.addresses_list(s.own_addresses.iter(), true, cx));
        }
        if s.own_addresses.len() >= MAX_OWN {
            own = own.child(description(
                t,
                t.setting("remote.direct.own.full_other")
                    .replace("{{count}}", &MAX_OWN.to_string()),
            ));
        } else if let Some(input) = &state.address_input {
            let disabled = state.is_busy() || input.read(cx).value().trim().is_empty();
            own = own.child(
                row()
                    .gap(px(8.))
                    .child(
                        styled_input(t, input, true, state.address_error.is_some())
                            .h(px(30.))
                            .flex_1()
                            .min_w_0()
                            .id("hosting-address-field")
                            .aria_label(t.setting("remote.direct.own.label")),
                    )
                    .child(
                        secondary_btn(
                            t,
                            "hosting-add-address",
                            t.setting("remote.direct.own.add"),
                            None,
                            cx,
                            move |this, window, cx| {
                                if !disabled {
                                    this.add_hosting_address(window, cx)
                                }
                            },
                        )
                        .when(disabled, |d| d.opacity(0.5).cursor_default()),
                    ),
            );
            if let Some(error) = state.address_error {
                let text = ["<strong>", "</strong>", "<code>", "</code>"]
                    .iter()
                    .fold(error.to_string(), |s, tag| s.replace(tag, ""));
                own = own.child(description(t, text).text_color(t.c("danger")));
            }
        }
        list = list.child(setting_block_row(
            t,
            ("remote-direct-own", rows, false),
            (
                t.setting("remote.direct.own.name"),
                Some(t.setting("remote.direct.own.description")),
            ),
            None,
            own,
        ));
        col()
            .child(group_head(
                t,
                t.setting("remote.direct.group"),
                None,
                None,
                None,
            ))
            .child(list)
    }

    fn addresses_list<'a>(
        &self,
        addresses: impl Iterator<Item = &'a String>,
        own: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let mut list = col()
            .w_full()
            .rounded(px(9.))
            .overflow_hidden()
            .bg(t.c("bg-subtle"));
        for (index, address) in addresses.enumerate() {
            let value = address.clone();
            let copy_label = if state.copied_address.as_ref() == Some(address) {
                t.tr("Copied", "已复制")
            } else {
                t.tr("Copy", "复制")
            };
            let copy = button(
                t,
                (
                    if own {
                        "own-address-copy"
                    } else {
                        "found-address-copy"
                    },
                    index,
                ),
                copy_label,
            )
            .flex_1()
            .min_w_0()
            .justify_start()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_size(px(t.ui))
                    .child(SharedString::new(address)),
            )
            .when(state.copied_address.as_ref() == Some(address), |d| {
                d.child(icon("Tick02Icon", 14., t.c("shell-muted")))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                this.live_hosts.incoming.copied_address = Some(value.clone());
                cx.notify();
            }));
            let mut line = row()
                .gap(px(8.))
                .min_h(px(36.))
                .px(px(12.))
                .when(index != 0, |d| {
                    d.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(copy);
            if own {
                let value = address.clone();
                line = line.child(
                    button(
                        t,
                        ("remove-own-address", index),
                        &t.setting("remote.direct.own.remove")
                            .replace("{{address}}", address),
                    )
                    .size(px(24.))
                    .rounded(px(6.))
                    .justify_center()
                    .child(icon("Cancel01Icon", 14., t.c("shell-muted")))
                    .when(!state.is_busy(), |d| {
                        d.hover(|d| d.bg(t.c("shell-hover"))).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.configure_hosting("removeAddress", json!(value), None, cx);
                            },
                        ))
                    }),
                );
            }
            list = list.child(line);
        }
        list
    }

    fn toggle_listen_target(&mut self, target: ListenTarget, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let Some(s) = &state.snapshot else {
            return;
        };
        let mut next = s.listen.clone().unwrap_or_default();
        if let Some(idx) = next.iter().position(|existing| existing == &target) {
            if next.len() <= 1 {
                state.listen_note = Some("remote.direct.listen.keepOne");
                cx.notify();
                return;
            }
            next.remove(idx);
        } else {
            if next.len() >= MAX_LISTEN_TARGETS {
                state.listen_note = Some("remote.direct.listen.full");
                cx.notify();
                return;
            }
            next.push(target);
        }
        state.listen_note = None;
        state.picking_listen = false;
        self.configure_hosting("listen", json!(next), None, cx);
    }

    fn render_listen_row(
        &self,
        s: &Snapshot,
        rows: RowState,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let picked_mode = s.listen.is_some() || state.picking_listen;
        let current = if picked_mode { "picked" } else { "all" };
        let mode = segmented(
            t,
            "hosting-listen-mode",
            current,
            &[
                ("all", t.setting("remote.direct.listen.all")),
                ("picked", t.setting("remote.direct.listen.picked")),
            ],
            cx,
            |app, value, _, cx| {
                if app.live_hosts.incoming.is_busy() {
                    return;
                }
                if value == "all" {
                    app.live_hosts.incoming.picking_listen = false;
                    app.live_hosts.incoming.listen_note = None;
                    if app
                        .live_hosts
                        .incoming
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.listen.is_some())
                    {
                        app.configure_hosting("listen", serde_json::Value::Null, None, cx);
                    } else {
                        cx.notify();
                    }
                } else {
                    let needs_pick = app
                        .live_hosts
                        .incoming
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.listen.is_none());
                    app.live_hosts.incoming.picking_listen = true;
                    if needs_pick {
                        app.live_hosts.incoming.listen_note = Some("remote.direct.listen.pick");
                    }
                    if app.live_hosts.incoming.listen_choices.is_none() && app.live.is_some() {
                        app.load_listen_choices(cx);
                    } else {
                        cx.notify();
                    }
                }
            },
        );
        let unavailable_label = |target: &ListenTarget| -> Option<&'static str> {
            let reason = s
                .unavailable
                .iter()
                .find(|entry| &entry.target == target)?
                .reason;
            Some(match reason {
                FailReason::AddressMissing => {
                    t.setting("remote.direct.listen.unavailable.address_missing")
                }
                FailReason::PortInUse => t.setting("remote.direct.listen.unavailable.port_in_use"),
                FailReason::NotPermitted => {
                    t.setting("remote.direct.listen.unavailable.not_permitted")
                }
                FailReason::Other => t.setting("remote.direct.listen.unavailable.other"),
            })
        };
        let mut body = col().gap(px(8.)).w_full();
        if picked_mode {
            let picked = s.listen.as_deref().unwrap_or(&[]);
            let busy = state.is_busy();
            if let Some(choices) = &state.listen_choices {
                if choices.is_empty() && picked.is_empty() {
                    body = body.child(description(t, t.setting("remote.direct.listen.noChoices")));
                } else {
                    let mut picker = col()
                        .w_full()
                        .rounded(px(9.))
                        .overflow_hidden()
                        .bg(t.c("bg-subtle"));
                    let mut row_idx = 0usize;
                    let mut shown_targets = Vec::new();
                    for choice in choices {
                        let iface_target = ListenTarget::Interface {
                            interface: choice.name.clone(),
                            family: None,
                        };
                        let iface_picked = picked.contains(&iface_target);
                        if iface_picked {
                            shown_targets.push(iface_target.clone());
                        }
                        let iface_unavail = unavailable_label(&iface_target);
                        let toggle_iface = iface_target.clone();
                        let iface_row = button(t, ("listen-iface", row_idx), &choice.name)
                            .w_full()
                            .min_h(px(36.))
                            .px(px(12.))
                            .py(px(6.))
                            .gap(px(8.))
                            .justify_between()
                            .when(row_idx > 0, |d| {
                                d.border_t(px(0.5)).border_color(t.c("border-subtle"))
                            })
                            .when(!busy, |d| {
                                d.hover(|d| d.bg(t.c("shell-hover"))).on_click(cx.listener(
                                    move |app, _, _, cx| {
                                        app.toggle_listen_target(toggle_iface.clone(), cx)
                                    },
                                ))
                            })
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui))
                                            .text_color(t.c("shell-strong"))
                                            .child(SharedString::new(&choice.name)),
                                    )
                                    .child(
                                        description(t, t.setting("remote.direct.listen.whole"))
                                            .text_size(px(t.ui - 1.5))
                                            .truncate(),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(6.))
                                    .when_some(iface_unavail, |el, msg| {
                                        el.child(status_pill(t, PillTone::Warning, msg))
                                    })
                                    .when(iface_picked, |el| {
                                        el.child(icon("Tick02Icon", 14., t.c("control-on")))
                                    }),
                            );
                        picker = picker.child(iface_row);
                        row_idx += 1;

                        for addr in &choice.addresses {
                            let addr_target = ListenTarget::Address {
                                address: addr.clone(),
                            };
                            let addr_picked = picked.contains(&addr_target);
                            if addr_picked {
                                shown_targets.push(addr_target.clone());
                            }
                            let (addr_selected, addr_interactive) =
                                listen_addr_state(iface_picked, addr_picked, busy);
                            let addr_unavail = unavailable_label(&addr_target);
                            let toggle_addr = addr_target.clone();
                            let addr_row = button(t, ("listen-addr", row_idx), addr)
                                .w_full()
                                .min_h(px(32.))
                                .pl(px(24.))
                                .pr(px(12.))
                                .py(px(4.))
                                .gap(px(8.))
                                .justify_between()
                                .border_t(px(0.5))
                                .border_color(t.c("border-subtle"))
                                .when(!addr_interactive, |d| d.cursor_default())
                                .when(addr_interactive, |d| {
                                    d.hover(|d| d.bg(t.c("shell-hover"))).on_click(cx.listener(
                                        move |app, _, _, cx| {
                                            app.toggle_listen_target(toggle_addr.clone(), cx)
                                        },
                                    ))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(if iface_picked {
                                            t.c("shell-muted")
                                        } else {
                                            t.c("shell-ink")
                                        })
                                        .child(SharedString::new(addr)),
                                )
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .when_some(addr_unavail, |el, msg| {
                                            el.child(status_pill(t, PillTone::Warning, msg))
                                        })
                                        .when(addr_selected, |el| {
                                            el.child(icon(
                                                "Tick02Icon",
                                                14.,
                                                if iface_picked && !addr_picked {
                                                    t.c("shell-muted")
                                                } else {
                                                    t.c("control-on")
                                                },
                                            ))
                                        }),
                                );
                            picker = picker.child(addr_row);
                            row_idx += 1;
                        }
                    }

                    // Show saved targets that are currently absent from network interfaces so
                    // the owner can see why they are unavailable or unpick them.
                    for target in picked {
                        if shown_targets.contains(target) {
                            continue;
                        }
                        let label = target.label();
                        let unavail = unavailable_label(target).unwrap_or_else(|| {
                            t.setting("remote.direct.listen.unavailable.address_missing")
                        });
                        let toggle_missing = target.clone();
                        let missing_row = button(t, ("listen-missing", row_idx), &label)
                            .w_full()
                            .min_h(px(34.))
                            .px(px(12.))
                            .py(px(5.))
                            .gap(px(8.))
                            .justify_between()
                            .when(row_idx > 0, |d| {
                                d.border_t(px(0.5)).border_color(t.c("border-subtle"))
                            })
                            .when(!busy, |d| {
                                d.hover(|d| d.bg(t.c("shell-hover"))).on_click(cx.listener(
                                    move |app, _, _, cx| {
                                        app.toggle_listen_target(toggle_missing.clone(), cx)
                                    },
                                ))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(label)),
                            )
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(status_pill(t, PillTone::Warning, unavail))
                                    .child(icon("Tick02Icon", 14., t.c("control-on"))),
                            );
                        picker = picker.child(missing_row);
                        row_idx += 1;
                    }
                    body = body.child(picker);
                }
            } else if state.listen_choices_failed {
                body = body.child(
                    row()
                        .gap(px(8.))
                        .child(description(
                            t,
                            t.tr(
                                "Could not read network interfaces.",
                                "无法读取本机网络接口列表。",
                            ),
                        ))
                        .child(secondary_btn(
                            t,
                            "hosting-listen-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            cx,
                            |app, _, cx| app.load_listen_choices(cx),
                        )),
                );
            } else if self.live.is_some() {
                body = body.child(description(
                    t,
                    t.tr("Reading network interfaces…", "正在读取本机网络接口…"),
                ));
            }

            if let Some(note_key) = state.listen_note {
                let text = t
                    .setting(note_key)
                    .replace("{{count}}", &MAX_LISTEN_TARGETS.to_string());
                body = body.child(description(t, text));
            } else if s.listen.as_ref().is_some_and(Vec::is_empty) {
                body = body.child(
                    description(t, t.setting("remote.direct.listen.none"))
                        .text_color(t.c("settings-warn-ink")),
                );
            } else if !s.unavailable.is_empty() {
                body = body.child(description(t, t.setting("remote.direct.listen.waiting")));
            }
        }
        setting_block_row(
            t,
            ("remote-direct-listen", rows, false),
            (
                t.setting("remote.direct.listen.name"),
                Some(t.setting("remote.direct.listen.description")),
            ),
            Some(mode.into_any_element()),
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{direct_address, listen_addr_state, web_switch_state};
    use crate::hosts_live::incoming::Snapshot;

    #[test]
    fn listen_address_covered_by_interface_is_selected_and_disabled() {
        assert_eq!(listen_addr_state(false, false, false), (false, true));
        assert_eq!(listen_addr_state(false, true, false), (true, true));
        assert_eq!(listen_addr_state(true, false, false), (true, false));
        assert_eq!(listen_addr_state(true, true, false), (true, false));
        assert_eq!(listen_addr_state(false, false, true), (false, false));
    }

    #[test]
    fn web_switch_follows_direct_availability_and_errors() {
        let mut snap: Snapshot = serde_json::from_value(serde_json::json!({
            "revision": 1,
            "state": "listening",
            "directEnabled": true,
            "webEnabled": false,
            "webAvailable": true,
            "webError": false,
        }))
        .unwrap();
        assert_eq!(web_switch_state(&snap), (false, true));
        snap.web_enabled = true;
        assert_eq!(web_switch_state(&snap), (true, true));
        snap.direct_enabled = false;
        assert_eq!(web_switch_state(&snap), (false, false));
        snap.direct_enabled = true;
        snap.web_available = false;
        assert_eq!(web_switch_state(&snap), (true, true));
        snap.web_enabled = false;
        assert_eq!(web_switch_state(&snap), (false, false));
        snap.web_available = true;
        snap.web_enabled = true;
        snap.web_error = true;
        assert_eq!(web_switch_state(&snap), (true, false));
    }
    #[test]
    fn address_grammar_matches_shared_direct_address() {
        for (raw, expected) in [
            (" Lab-A.example.org:0080 ", "Lab-A.example.org:80"),
            ("[::1]:65535", "[::1]:65535"),
            ("1.2.3.4:1", "1.2.3.4:1"),
            ("[::ffff:192.168.0.1]:123", "[::ffff:192.168.0.1]:123"),
        ] {
            assert_eq!(direct_address(raw).as_deref(), Some(expected));
        }
        for raw in [
            "",
            ":2",
            "[::1]",
            "::1:3000",
            "[::g]:1",
            "https://example.org:443",
            "u:p@host:4",
            "a.2:4",
            "1.2.3.456:6",
            "8.008.0.1:2",
            "port:0",
            "-host:99",
            "host-:111",
            "h:000001",
            "h:65536",
            "h:+8",
        ] {
            assert_eq!(direct_address(raw), None, "{raw}");
        }
    }
}
