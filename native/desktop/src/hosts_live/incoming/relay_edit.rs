//! Local forms for adding, editing and rotating credentials of a private relay.
use super::{PendingKind, safe_error_message, view::description};
use crate::{
    Workbench,
    hosts_live::view::{field_block, input_with_state},
    settings::controls::{ghost_btn, primary_btn},
    ui::{Theme, col, row},
};
use gpui::{
    AppContext as _, Context, Div, Entity, Focusable as _, Subscription, Window, prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::json;
use url::Url;

pub(super) struct Editor {
    pub(super) slot: Option<String>,
    original: Option<(String, String, bool)>,
    replace: bool,
    address: Entity<InputState>,
    key: Entity<InputState>,
    alias: Entity<InputState>,
    pin: Option<(String, String)>,
    issue: Option<&'static str>,
    _events: Vec<Subscription>,
}

fn relay_problem(t: Theme, code: &str, origin: &str, pinned: bool) -> String {
    let name = match code {
        "auth_required" | "relay_key" => "key",
        "relay_key_refused" => {
            return format!(
                "{} kettu-relay link {}",
                t.setting("remote.relay.own.problem.key_refused"),
                t.setting("remote.relay.own.problem.key_refusedEnd")
            );
        }
        "relay_certificate" if pinned => "certificatePinned",
        "not_found" => "not_found",
        "relay_address"
        | "relay_http"
        | "relay_kettu"
        | "relay_certificate"
        | "relay_unreachable"
        | "relay_not_kettu"
        | "relay_protocol"
        | "relay_no_access_key"
        | "relay_duplicate"
        | "relay_limit_reached"
        | "relay_not_found"
        | "relay_invalid_name" => &code[6..],
        _ => return safe_error_message(t, code).to_owned(),
    };
    let url = Url::parse(origin).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    let port = url
        .as_ref()
        .and_then(Url::port_or_known_default)
        .map(|port| port.to_string())
        .unwrap_or_default();
    t.setting(&format!("remote.relay.own.problem.{name}"))
        .replace("{{host}}", host)
        .replace("{{port}}", &port)
}

fn origin(address: &str) -> Option<String> {
    let raw = address.trim();
    let input = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let url = Url::parse(&input).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn split_link(link: &str) -> Option<(String, String, Option<String>)> {
    let (base, fragment) = link.trim().split_once('#')?;
    let address = origin(base)?;
    let mut key = None;
    let mut pin = None;
    for (name, value) in url::form_urlencoded::parse(fragment.as_bytes()) {
        match name.as_ref() {
            "key" if key.is_none() => key = Some(value.into_owned()),
            "pin" if pin.is_none() => pin = Some(value.into_owned()),
            _ => return None,
        }
    }
    Some((address, key.filter(|s| !s.is_empty())?, pin))
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn relay_address_field(&self) -> Option<&Entity<InputState>> {
        self.live_hosts
            .incoming
            .relay_edit
            .as_ref()
            .map(|e| &e.address)
    }

    pub(super) fn clear_relay_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.live_hosts.incoming.relay_edit.take() {
            editor.key.update(cx, |state, cx| state.clean(window, cx));
            editor
                .address
                .update(cx, |state, cx| state.clean(window, cx));
        }
    }

    pub(crate) fn escape_relay_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &self.live_hosts.incoming;
        let Some(editor) = &state.relay_edit else {
            return false;
        };
        if self.settings.open_menu.is_some() || self.settings.has_settings_overlay_focus(window, cx)
        {
            return false;
        }
        if state.is_busy()
            || [&editor.address, &editor.key, &editor.alias]
                .iter()
                .any(|field| field.read(cx).is_composing())
        {
            return true;
        }
        self.clear_relay_editor(window, cx);
        self.focus.focus(window, cx);
        true
    }

    pub(super) fn edit_relay(
        &mut self,
        slot: Option<&str>,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_hosts.incoming.is_busy() {
            return;
        }
        let Some(s) = self.live_hosts.incoming.snapshot.as_ref() else {
            return;
        };
        let entry = slot.and_then(|slot| {
            s.relay
                .pools
                .iter()
                .find(|p| p.slot == slot && p.slot.starts_with("own:"))
        });
        if slot.is_some() && entry.is_none() {
            return;
        }
        let original = entry.and_then(|p| {
            Some((
                p.url.clone()?,
                p.alias.clone().unwrap_or_default(),
                p.pinned,
            ))
        });
        let base = original.as_ref().map(|o| o.0.as_str()).unwrap_or_default();
        let name = original.as_ref().map(|o| o.1.as_str()).unwrap_or_default();
        let t = self.theme;
        let address = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(base.to_owned())
                .placeholder("https://relay.example.com")
                .validate(|s, _| s.len() <= 2048 && !s.contains(char::is_control))
        });
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("krk_…")
                .validate(|s, _| s.len() <= 2048 && !s.contains(char::is_control))
        });
        let alias = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(name.to_owned())
                .placeholder(t.setting("remote.relay.combo.aliasPlaceholder"))
                .validate(|s, _| s.chars().count() <= 64 && !s.contains(char::is_control))
        });
        let mut events = Vec::new();
        for field in [&address, &key, &alias] {
            events.push(cx.subscribe_in(
                field,
                window,
                |app, ent, event: &InputEvent, window, cx| {
                    if ent.read(cx).is_composing() {
                        return;
                    }
                    match event {
                        InputEvent::Change => app.relay_field_changed(ent.clone(), window, cx),
                        InputEvent::PressEnter { .. } => app.save_private_relay(cx),
                        _ => {}
                    }
                },
            ));
        }
        self.clear_relay_editor(window, cx);
        let focus = if replace { &key } else { &address };
        focus.read(cx).focus_handle(cx).focus(window, cx);
        let state = &mut self.live_hosts.incoming;
        state.last_error = None;
        state.relay_edit = Some(Editor {
            slot: slot.map(str::to_owned),
            original,
            replace,
            address,
            key,
            alias,
            pin: None,
            issue: None,
            _events: events,
        });
        cx.notify();
    }

    fn relay_field_changed(
        &mut self,
        ent: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_hosts.incoming;
        let Some(edit) = state.relay_edit.as_mut() else {
            return;
        };
        if ent != edit.address && ent != edit.key && ent != edit.alias {
            return;
        }
        state.last_error = None;
        let text = ent.read(cx).value();
        if !(ent == edit.address
            && text.is_empty()
            && edit.issue == Some("remote.relay.own.problem.address"))
        {
            edit.issue = None;
        }
        if (ent == edit.address || (ent == edit.key && text.contains("://"))) && text.contains('#')
        {
            if let Some((address, key, pin)) = split_link(&text)
                && (!edit.replace || edit.original.as_ref().is_some_and(|old| old.0 == address))
            {
                edit.pin = pin.map(|p| (address.clone(), p));
                edit.address
                    .update(cx, |state, cx| state.set_value(address, window, cx));
                edit.key
                    .update(cx, |state, cx| state.set_value(key, window, cx));
            } else {
                if ent == edit.address {
                    ent.update(cx, |state, cx| state.clean(window, cx));
                }
                edit.issue = Some(if ent == edit.address {
                    "remote.relay.own.problem.address"
                } else {
                    "remote.relay.own.problem.key"
                });
            }
        }
        cx.notify();
    }

    fn save_private_relay(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.hosting_needs_service(cx);
            return;
        }
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let Some(edit) = state.relay_edit.as_mut() else {
            return;
        };
        if [&edit.address, &edit.alias, &edit.key]
            .iter()
            .any(|input| input.read(cx).is_composing())
        {
            return;
        }
        let Some(mut address) = origin(&edit.address.read(cx).value()) else {
            edit.issue = Some("remote.relay.own.problem.address");
            cx.notify();
            return;
        };
        let key = edit.key.read(cx).value().trim().to_owned();
        let name = edit.alias.read(cx).value().trim().to_owned();
        if let Some((url, pin)) = &edit.pin
            && url == &address
        {
            address.push_str("#pin=");
            address.push_str(
                &url::form_urlencoded::byte_serialize(pin.as_bytes()).collect::<String>(),
            );
        }
        let entry = state.snapshot.as_ref().and_then(|s| {
            s.relay
                .pools
                .iter()
                .find(|p| Some(&p.slot) == edit.slot.as_ref())
        });
        if edit.original
            != entry.and_then(|p| {
                Some((
                    p.url.clone()?,
                    p.alias.clone().unwrap_or_default(),
                    p.pinned,
                ))
            })
        {
            state.record_error("conflict".to_owned());
            cx.notify();
            return;
        }
        let requires = edit.replace
            || entry.is_none_or(|p| p.url.as_deref() != Some(&address) || p.state == "missing_key");
        if (requires && key.is_empty())
            || (!key.is_empty()
                && (!(16..=512).contains(&key.len())
                    || !key.bytes().all(|b| b.is_ascii_graphic())
                    || key.contains("://")))
        {
            edit.issue = Some("remote.relay.own.problem.key");
            cx.notify();
            return;
        }
        let mut data = json!({"address":address,"name":name,"key":key});
        let field = if let Some(id) = edit.slot.as_deref().and_then(|s| s.strip_prefix("own:")) {
            data["id"] = json!(id);
            "updateRelay"
        } else {
            "addRelay"
        };
        self.configure_hosting(field, data, None, cx);
    }

    pub(super) fn relay_editor(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let Some(editor) = state.relay_edit.as_ref() else {
            return col();
        };
        let editing = editor.slot.is_some();
        let saving = state
            .pending
            .as_ref()
            .is_some_and(|pending| matches!(pending.kind, PendingKind::SaveRelay));
        let current = origin(&editor.address.read(cx).value()).unwrap_or_default();
        let same_origin = editor
            .original
            .as_ref()
            .is_some_and(|(address, _, _)| address == &current);
        let new_pin = editor
            .pin
            .as_ref()
            .is_some_and(|(address, _)| address == &current);
        let pinned = new_pin || same_origin && editor.original.as_ref().is_some_and(|p| p.2);
        let mut form = col().min_w_0().w_full().gap(px(8.));
        if editor.replace {
            form = form.child(field_block(
                t,
                t.setting("remote.relay.own.address"),
                description(t, current.clone()).font_family("JetBrains Mono"),
            ));
        } else {
            form = form
                .child(field_block(
                    t,
                    t.setting("remote.relay.own.address"),
                    input_with_state(
                        t,
                        &editor.address,
                        true,
                        editor.issue == Some("remote.relay.own.problem.address"),
                        saving,
                    )
                    .w_full(),
                ))
                .child(description(
                    t,
                    t.setting(if pinned {
                        "remote.relay.own.pinnedHint"
                    } else {
                        "remote.relay.own.addressHint"
                    }),
                ));
        }
        form = form
            .child(field_block(
                t,
                t.setting("remote.relay.own.key"),
                input_with_state(
                    t,
                    &editor.key,
                    true,
                    editor.issue == Some("remote.relay.own.problem.key"),
                    saving,
                )
                .w_full(),
            ))
            .child(description(
                t,
                if same_origin && !editor.replace && !new_pin {
                    t.tr(
                        "Leave blank to keep the key for the same address.",
                        "地址不变时，留空可继续使用已保存的密钥。",
                    )
                } else {
                    t.setting("remote.relay.own.keyHint")
                },
            ));
        if !editor.replace {
            form = form
                .child(field_block(
                    t,
                    t.setting("remote.relay.combo.aliasLabel"),
                    input_with_state(t, &editor.alias, false, false, saving).w_full(),
                ))
                .child(description(t, t.setting("remote.relay.combo.aliasHint")));
        }
        if editing && !editor.replace && !current.is_empty() && (!same_origin || new_pin) {
            let offline = state
                .snapshot
                .as_ref()
                .map_or(0, |s| s.devices.iter().filter(|d| !d.online).count());
            if offline > 0 {
                let title = t.setting(if offline == 1 {
                    "remote.relay.confirm.offlineTitle_one"
                } else {
                    "remote.relay.confirm.offlineTitle_other"
                });
                let body = t.setting(if offline == 1 {
                    "remote.relay.confirm.offlineBody_one"
                } else {
                    "remote.relay.confirm.offlineBody_other"
                });
                form = form.child(
                    col()
                        .gap(px(4.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("warning").opacity(0.1))
                        .child(
                            description(t, title.replace("{{count}}", &offline.to_string()))
                                .text_color(t.c("warning")),
                        )
                        .child(description(
                            t,
                            body.replace("{{count}}", &offline.to_string()),
                        )),
                );
            }
        }
        let error = editor
            .issue
            .map(|key| t.setting(key).to_owned())
            .or_else(|| {
                state
                    .last_error
                    .as_deref()
                    .map(|e| relay_problem(t, e, &current, pinned))
            });
        if let Some(error) = error {
            form = form.child(description(t, error).text_color(t.c("danger")));
        }
        if saving {
            return form.child(description(t, t.setting("remote.relay.own.checking")));
        }
        form.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .child(ghost_btn(
                    t,
                    "hosting-own-docs",
                    t.setting("remote.relay.own.docs"),
                    cx,
                    move |app, window, cx| {
                        app.request_link(t.setting("remote.relay.own.docsUrl"), window, cx)
                    },
                ))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(ghost_btn(
                            t,
                            "hosting-import-cancel",
                            t.setting("remote.relay.own.cancel"),
                            cx,
                            |app, window, cx| {
                                app.clear_relay_editor(window, cx);
                                cx.notify();
                            },
                        ))
                        .child(primary_btn(
                            t,
                            "hosting-import",
                            t.setting(if editing {
                                "remote.relay.combo.saveConfirm"
                            } else {
                                "remote.relay.combo.addConfirm"
                            }),
                            None,
                            cx,
                            |app, _, cx| app.save_private_relay(cx),
                        )),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relay_problem_messages_use_the_reviewed_destination_and_never_the_key() {
        for zh in [true, false] {
            let t = Theme {
                zh,
                dark: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            for code in [
                "relay_key",
                "relay_http",
                "relay_kettu",
                "relay_address",
                "relay_certificate",
                "relay_not_kettu",
                "relay_protocol",
                "relay_no_access_key",
                "relay_key_refused",
                "relay_duplicate",
                "relay_limit_reached",
                "relay_not_found",
                "relay_invalid_name",
                "relay_unreachable",
            ] {
                let text = relay_problem(t, code, "https://relay.example.org:8228", false);
                assert!(!text.is_empty() && !text.contains("{{"));
                if code == "relay_unreachable" {
                    assert!(text.contains("relay.example.org") && text.contains("8228"));
                }
            }
            assert_eq!(
                relay_problem(t, "relay_certificate", "https://relay.example.org", true),
                t.setting("remote.relay.own.problem.certificatePinned")
            );
        }
    }

    #[test]
    fn pasted_relay_links_split_off_the_masked_key_and_preserve_the_pin() {
        let (address, _, pin) =
            split_link("https://EXAMPLE.org:8443/#key=sample%2Bvalue&pin=a%2Fb").unwrap();
        assert_eq!(address, "https://example.org:8443");
        assert_eq!(pin.as_deref(), Some("a/b"));
        assert!(split_link("https://example.org#key=one&key=two").is_none());
        assert!(split_link("https://user@example.org#key=sample").is_none());
        assert_eq!(
            origin("example.org").as_deref(),
            Some("https://example.org")
        );
        assert!(origin("https://example.org/path").is_none());
    }
}
