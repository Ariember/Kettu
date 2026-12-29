//! Settings for connections initiated by this device. The service resolves a
//! relay choice against the host's current revision and owns the route data.
mod dialog;
mod overrides;
mod view;

use gpui::{Context, Entity, FocusHandle, Focusable, Subscription, Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{PendingKind, incoming::direct_address};
use crate::{
    Workbench,
    settings::{SectionId, SubPage},
};

const MAX_ADDRESSES: usize = 64;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Follow,
    Auto,
    Prefer,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct Routes {
    kind: String,
    failover: bool,
    rtt: Option<u32>,
    mode: Mode,
    chain: Vec<Relay>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Relay {
    kind: String,
    name: Option<String>,
    active: bool,
    preferred: bool,
    pinned: bool,
    desktop: bool,
    rank: Option<usize>,
    rtt: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Node {
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) name: Option<String>,
    pub(super) active: bool,
    preferred: bool,
    pub(super) rtt: Option<u32>,
}

impl Node {
    fn label(&self, t: crate::ui::Theme) -> String {
        if self.id == "main" {
            t.setting("remote.relay.regionMain").to_owned()
        } else {
            self.name.clone().unwrap_or_else(|| {
                t.setting("remote.relay.region")
                    .replace("{{id}}", &self.id.to_ascii_uppercase())
            })
        }
    }
}

pub(super) struct Dialog {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    addresses: Option<Editor>,
    overrides: bool,
    save: Option<u32>,
}

struct Editor {
    id: String,
    original: Vec<String>,
    items: Vec<String>,
    input: Entity<InputState>,
    _listener: Subscription,
    problem: Option<&'static str>,
}

impl Workbench {
    pub(crate) fn host_route_focus(&self) -> Option<&FocusHandle> {
        self.live_hosts.route_dialog.as_ref().map(|d| &d.focus)
    }

    fn edit_addresses(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.live_hosts;
        let Some(host) = state.snapshot.as_ref().and_then(|s| s.host(id)) else {
            return;
        };
        if state.is_busy() || host.is_ssh || host.is_removed() {
            return;
        }
        let original = host.direct_addresses.clone();
        let placeholder = self.theme.setting("remote.direct.own.placeholder");
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .validate(|s, _| s.chars().count() <= 300 && !s.contains(char::is_control))
        });
        let listener = cx.subscribe_in(&input, window, |app, ent, ev: &InputEvent, window, cx| {
            if let Some(edit) = app
                .live_hosts
                .route_dialog
                .as_mut()
                .and_then(|d| d.addresses.as_mut())
                .filter(|e| &e.input == ent)
            {
                match ev {
                    InputEvent::Change => {
                        edit.problem = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } if !ent.read(cx).is_composing() => {
                        app.add_computer_address(window, cx)
                    }
                    _ => {}
                }
            }
        });
        let edit = Editor {
            id: id.to_string(),
            items: original.clone(),
            original,
            input,
            _listener: listener,
            problem: None,
        };
        self.open_route_dialog(Some(edit), window, cx);
    }

    fn open_route_dialog(
        &mut self,
        addresses: Option<Editor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        let focus = cx.focus_handle().tab_stop(true);
        if let Some(edit) = &addresses
            && edit.items.len() < MAX_ADDRESSES
        {
            edit.input.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            focus.focus(window, cx);
        }
        self.live_hosts.last_error = None;
        self.live_hosts.route_dialog = Some(Dialog {
            previous,
            focus,
            addresses,
            overrides: false,
            save: None,
        });
        cx.notify();
    }

    pub(crate) fn close_route_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = &self.live_hosts.route_dialog else {
            return false;
        };
        if d.addresses
            .as_ref()
            .is_some_and(|a| a.input.read(cx).is_composing())
        {
            return true;
        }
        if let Some(d) = self.live_hosts.route_dialog.take() {
            d.previous
                .unwrap_or_else(|| self.focus.clone())
                .focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn sync_route_dialog(
        &mut self,
        token: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(d) = &mut self.live_hosts.route_dialog
            && d.save == Some(token)
        {
            d.save = None;
            if self.live_hosts.last_error.is_none() {
                self.close_route_dialog(window, cx);
            }
        }
    }

    fn add_computer_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy() {
            return;
        }
        let Some(edit) = self
            .live_hosts
            .route_dialog
            .as_mut()
            .and_then(|d| d.addresses.as_mut())
        else {
            return;
        };
        let input = edit.input.read(cx);
        let raw = input.value();
        if input.is_composing() || raw.trim().is_empty() || edit.items.len() >= MAX_ADDRESSES {
            return;
        }
        match direct_address(&raw) {
            None => edit.problem = Some("remote.direct.own.invalid"),
            Some(address) if edit.items.iter().any(|s| s.eq_ignore_ascii_case(&address)) => {
                edit.problem = Some("remote.direct.own.repeat")
            }
            Some(address) => {
                edit.items.push(address);
                edit.problem = None;
                edit.input.update(cx, |v, cx| v.clean(window, cx));
            }
        }
        cx.notify();
    }

    fn save_computer_addresses(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts;
        let Some(edit) = state
            .route_dialog
            .as_ref()
            .and_then(|d| d.addresses.as_ref())
        else {
            return;
        };
        if state.is_busy()
            || edit.input.read(cx).is_composing()
            || edit.original == edit.items
            || edit.items.is_empty()
        {
            return;
        }
        let Some(s) = &state.snapshot else {
            return;
        };
        if !matches!(&self.settings.subpage,Some(SubPage::HostDetail(id)) if id==&edit.id)
            || !s.host(&edit.id).is_some_and(|h| {
                !h.is_removed() && !h.is_ssh && h.direct_addresses == edit.original
            })
        {
            state.record_error("conflict".into());
            cx.notify();
            return;
        }
        let request = json!({"action":"hostAddresses","hostId":edit.id,"selection":edit.items,"expectedRevision":s.revision});
        self.send_route_change(request, true, cx);
    }

    fn set_route_mode(&mut self, revision: u64, selection: Value, cx: &mut Context<Self>) {
        let Some(SubPage::HostDetail(id)) = &self.settings.subpage else {
            return;
        };
        self.send_route_change(json!({"action":"hostRoute","hostId":id,"selection":selection,"expectedRevision":revision}),false,cx);
    }

    fn choose_relay_node(&mut self, revision: u64, id: Option<&str>, cx: &mut Context<Self>) {
        self.send_route_change(
            json!({"action":"relayPreference","selection":id,"expectedRevision":revision}),
            true,
            cx,
        );
    }

    fn send_route_change(&mut self, request: Value, close: bool, cx: &mut Context<Self>) {
        if self.live_hosts.is_busy()
            || !matches!(self.settings.section, SectionId::Remote | SectionId::Hosts)
            || (self.settings.section == SectionId::Remote && self.settings.host_scope.is_some())
            || self.is_remote_workspace()
        {
            return;
        }
        self.request_hosts(request, PendingKind::Mutation(None), cx);
        if close && let Some(dialog) = &mut self.live_hosts.route_dialog {
            dialog.save = self.live_hosts.pending.as_ref().map(|p| p.token);
        }
    }
}
