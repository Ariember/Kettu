//! Local direct addresses are public endpoints only. Pairing material stays on the host.
use gpui::{
    AppContext as _, ClipboardItem, Context, Div, Focusable, SharedString, Window, div, prelude::*,
    px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::json;
use std::net::{Ipv4Addr, Ipv6Addr};

use super::{
    FailReason, HostState, PendingKind, Snapshot, State, fail_reason_message, parse_optional_port,
    view::description,
};
use crate::{
    Workbench,
    hosts_live::view::{button, styled_input},
    settings::controls::{
        RowState, card, group_head, secondary_btn, setting_block_row, setting_row, switch_btn,
    },
    ui::{Theme, col, icon, row},
};

const MAX_OWN: usize = 10;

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
        let web = on && s.web_enabled;
        let available = on && (s.web_available || web) && !s.web_error;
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
        list=list.child(setting_row(t,"remote-direct-web",RowState{narrow:false,..rows},false,t.setting("remote.direct.web.name"),Some(web_note),
            switch_btn(t,"hosting-web",web, state.is_busy()||!available,cx,move |this,_,cx|{
                this.request_hosting(json!({"action":"directWeb","enabled":!web,"revision":revision,"confirmed":true}),PendingKind::Mutation(None),cx);
            }).aria_label(t.setting("remote.direct.web.name"))));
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
                Some(fail_reason_message(
                    t,
                    s.reason.unwrap_or(FailReason::Other),
                    s.port,
                ))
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
}

#[cfg(test)]
mod tests {
    use super::direct_address;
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
