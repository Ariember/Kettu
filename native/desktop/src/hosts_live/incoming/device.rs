//! The incoming device page never needs a pairing link, key, or session body.
use gpui::{
    AppContext as _, Context, Div, Entity, Focusable, FontWeight, Subscription, Window, div,
    prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    PairedDevice, PendingKind, Snapshot, State, session_via_label,
    view::{description, device_type, render_error_banner},
};
use crate::{
    Workbench,
    hosts_live::view::{button, styled_input},
    routines_live::format_timestamp_short,
    settings::{
        SectionId, SubPage,
        controls::{
            PillTone, card, danger_btn, ghost_btn, group_head, secondary_btn, setting_row,
            status_pill, switch_btn,
        },
    },
    ui::{Theme, col, icon, row},
    usage_live::format_local_month_day,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    device_id: String,
    events: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    at: i64,
    kind: String,
    via: Option<String>,
    from: Option<String>,
    to: Option<String>,
    by: Option<String>,
    title: Option<String>,
    project: Option<String>,
}

impl Event {
    fn label(&self, t: Theme, desktop: bool) -> String {
        let text = match self.kind.as_str() {
            "paired" => match self.via.as_deref() {
                Some("ssh") => t.setting("remote.device.events.pairedSsh"),
                Some("account") => t.setting("remote.device.events.pairedAccount"),
                Some("reverse") => t.setting("remote.device.events.pairedReverse"),
                _ if desktop => t.setting("remote.device.events.pairedLink"),
                _ => t.setting("remote.device.events.paired"),
            },
            "connected" => t.setting("remote.device.events.connected"),
            "renamed" => {
                if self.by.as_deref() == Some("device") {
                    t.setting("remote.device.events.renamedOnDevice")
                } else {
                    t.setting("remote.device.events.renamed")
                }
            }
            "removed" => match self.by.as_deref() {
                Some("reset") => t.setting("remote.device.events.removedReset"),
                Some("unseen") => t.setting("remote.device.events.removedUnseen"),
                _ => t.setting("remote.device.events.removed"),
            },
            "session-created" => {
                if self.title.is_some() {
                    t.setting("remote.device.events.sessionCreated")
                } else {
                    t.setting("remote.device.events.sessionCreatedUnknown")
                }
            }
            "session-archived" => {
                if self.title.is_some() {
                    t.setting("remote.device.events.sessionArchived")
                } else {
                    t.setting("remote.device.events.sessionArchivedUnknown")
                }
            }
            "session-deleted" => {
                if self.title.is_some() {
                    t.setting("remote.device.events.sessionDeleted")
                } else {
                    t.setting("remote.device.events.sessionDeletedUnknown")
                }
            }
            "terminal-opened" => t.setting("remote.device.events.terminalOpened"),
            "terminal-closed" => t.setting("remote.device.events.terminalClosed"),
            _ => t.tr("Unknown activity", "未知活动"),
        };
        text.replace("{{title}}", self.title.as_deref().unwrap_or_default())
            .replace("{{from}}", self.from.as_deref().unwrap_or("—"))
            .replace("{{to}}", self.to.as_deref().unwrap_or("—"))
    }
}

struct Editing {
    input: Entity<InputState>,
    _listener: Subscription,
    revision: u64,
}

pub(super) struct Detail {
    device: PairedDevice,
    edit: Option<Editing>,
    events: Option<Vec<Event>>,
    failed: bool,
}

impl Detail {
    fn joined(&self, t: Theme) -> String {
        let Some(date) = self.device.added_at else {
            return "—".into();
        };
        let via = self
            .events
            .as_ref()
            .and_then(|es| es.iter().find(|e| e.kind == "paired"))
            .and_then(|e| e.via.as_deref());
        let label = match via {
            Some("account") => t.setting("remote.device.joinedAccount"),
            Some("ssh") => t.setting("remote.device.joinedSsh"),
            Some("reverse") => t.setting("remote.device.joinedReverse"),
            _ if self.device.kind == "desktop" => t.setting("remote.device.joinedLink"),
            _ => t.setting("remote.device.joinedScan"),
        };
        label.replace("{{date}}", &format_local_month_day(date, t))
    }

    fn active(&self, t: Theme, cx: &mut Context<Workbench>) -> Div {
        let Some(events) = &self.events else {
            return if self.failed {
                row()
                    .gap(px(8.))
                    .child(description(
                        t,
                        t.tr("Could not load activity.", "无法读取活动记录。"),
                    ))
                    .child(secondary_btn(
                        t,
                        "reload-device-events",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |app, _, cx| {
                            if let Some(detail) = &mut app.live_hosts.incoming.detail {
                                detail.failed = false;
                            }
                            cx.notify();
                        },
                    ))
            } else {
                description(t, t.tr("Loading…", "正在读取…"))
            };
        };
        if events.is_empty() {
            return description(t, t.setting("remote.device.noActivity"));
        }
        let mut list = card(t, false);
        for (i, e) in events.iter().enumerate() {
            list = list.child(
                row()
                    .gap(px(12.))
                    .min_h(px(40.))
                    .px(px(16.))
                    .py(px(8.))
                    .when(i > 0, |d| {
                        d.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(
                        description(t, format_timestamp_short(e.at, t))
                            .w(px(96.))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui))
                            .child(e.label(t, self.device.kind == "desktop")),
                    )
                    .when_some(e.project.as_ref(), |d, project| {
                        d.child(description(t, project.clone()).max_w(px(110.)).truncate())
                    }),
            );
        }
        list
    }
}

impl State {
    pub(super) fn accept_activity(&mut self, id: &str, result: Result<Value, String>) {
        if !self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.device(id).is_some())
        {
            return;
        }
        let Some(detail) = self.detail.as_mut().filter(|d| d.device.id == id) else {
            return;
        };
        let history = result
            .ok()
            .and_then(|value| serde_json::from_value::<History>(value).ok())
            .filter(|h| h.device_id == id && h.events.len() <= 500);
        detail.failed = history.is_none();
        detail.events = history.map(|h| h.events);
    }
}

impl Workbench {
    pub(in crate::hosts_live) fn open_device_detail(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings.open_section(SectionId::Remote);
        self.settings.subpage = Some(SubPage::DeviceDetail(id));
        self.live_hosts.incoming.detail = None;
        self.sync_device_detail(&None, cx);
        cx.notify();
    }

    pub(super) fn sync_device_detail(
        &mut self,
        saved: &Option<PendingKind>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_hosts.incoming;
        let Some(SubPage::DeviceDetail(id)) = &self.settings.subpage else {
            state.detail = None;
            return;
        };
        let Some(device) = state.snapshot.as_ref().and_then(|s| s.device(id)) else {
            state.detail = None;
            return;
        };
        if let Some(detail) = &mut state.detail
            && detail.device.id == *id
        {
            if detail.device != *device {
                detail.events = None;
                detail.failed = false;
                if detail.device.name != device.name {
                    detail.edit = None;
                }
                detail.device = device.clone();
            }
            if matches!(saved,Some(PendingKind::RenameDevice(target)) if target==id) {
                detail.edit = None;
                detail.events = None;
            }
        } else {
            state.detail = Some(Detail {
                device: device.clone(),
                edit: None,
                events: None,
                failed: false,
            });
        }
        if !state.is_busy()
            && let Some(detail) = &mut state.detail
            && detail.events.is_none()
            && !detail.failed
        {
            self.request_hosting(
                json!({"action":"deviceActivity","deviceId":id}),
                PendingKind::Activity(id.clone()),
                cx,
            );
            if !self.live_hosts.incoming.is_busy()
                && let Some(detail) = &mut self.live_hosts.incoming.detail
            {
                detail.failed = true;
            }
        }
    }

    fn edit_device_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let (Some(detail), Some(status)) = (&mut state.detail, &state.snapshot) else {
            return;
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(detail.device.name.clone())
                .validate(|v, _| v.chars().count() <= 64 && !v.contains(char::is_control))
        });
        let listener =
            cx.subscribe_in(
                &input,
                window,
                |app, ent, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } if !ent.read(cx).is_composing() => {
                        app.save_device_name(cx)
                    }
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            );
        input.read(cx).focus_handle(cx).focus(window, cx);
        detail.edit = Some(Editing {
            input,
            _listener: listener,
            revision: status.revision,
        });
        cx.notify();
    }

    fn save_device_name(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.live_hosts.incoming;
        if state.is_busy() {
            return;
        }
        let Some(detail) = &mut state.detail else {
            return;
        };
        let Some(edit) = &detail.edit else {
            return;
        };
        let value = edit.input.read(cx);
        if value.is_composing() {
            return;
        }
        let name = value.value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        if name == detail.device.name {
            detail.edit = None;
            cx.notify();
            return;
        }
        if !matches!(&self.settings.subpage,Some(SubPage::DeviceDetail(id)) if id==&detail.device.id)
        {
            return;
        }
        let id = detail.device.id.clone();
        let revision = edit.revision;
        self.request_hosting(
            json!({"action":"renameDevice","deviceId":id,"name":name,"revision":revision}),
            PendingKind::RenameDevice(id),
            cx,
        );
    }

    pub(crate) fn cancel_device_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(SubPage::DeviceDetail(id)) = &self.settings.subpage else {
            return false;
        };
        let Some(detail) = self
            .live_hosts
            .incoming
            .detail
            .as_mut()
            .filter(|d| &d.device.id == id)
        else {
            return false;
        };
        let Some(edit) = &detail.edit else {
            return false;
        };
        if !edit.input.read(cx).is_composing() {
            detail.edit = None;
            self.focus.focus(window, cx);
            cx.notify();
        }
        true
    }

    pub(crate) fn render_device_detail(&mut self, id: &str, cx: &mut Context<Self>) -> Div {
        self.sync_device_detail(&None, cx);
        let t = self.theme;
        let state = &self.live_hosts.incoming;
        let mut page = col().child(row().child(ghost_btn(
            t,
            "device-back",
            t.setting("sections.remote"),
            cx,
            |this, _, cx| {
                this.live_hosts.incoming.detail = None;
                this.settings.open_section(SectionId::Remote);
                cx.notify();
            },
        )));
        if let Some(code) = &state.last_error {
            page = page.child(render_error_banner(
                t,
                self.settings.narrow_page,
                code,
                state.is_busy(),
                cx,
            ));
        }
        let Some(detail) = state.detail.as_ref().filter(|d| d.device.id == id) else {
            return page.child(description(t, t.setting("remote.device.gone")));
        };
        let device = &detail.device;
        let (glyph, kind) = device_type(t, device);
        let mut identity = row().gap(px(12.)).mt(px(10.)).child(
            row()
                .size(px(42.))
                .rounded(px(10.))
                .justify_center()
                .bg(t.c("bg-subtle"))
                .child(icon(glyph, 22., t.c("shell-muted"))),
        );
        if let Some(edit) = &detail.edit {
            let disabled = state.is_busy() || edit.input.read(cx).value().trim().is_empty();
            identity = identity.child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        styled_input(t, &edit.input, false, false)
                            .flex_1()
                            .min_w(px(80.))
                            .max_w(px(320.)),
                    )
                    .child(
                        secondary_btn(
                            t,
                            "device-name-save",
                            t.tr("Save", "保存"),
                            None,
                            cx,
                            move |app, _, cx| {
                                if !disabled {
                                    app.save_device_name(cx)
                                }
                            },
                        )
                        .when(disabled, |d| d.opacity(0.5).cursor_default()),
                    )
                    .child(ghost_btn(
                        t,
                        "device-name-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |app, window, cx| {
                            app.cancel_device_name(window, cx);
                        },
                    )),
            );
        } else {
            let subtitle = if let Some(model) = device.model.as_ref().filter(|m| !m.is_empty()) {
                format!("{kind} · {model}")
            } else {
                kind
            };
            identity =
                identity
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .w_full()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(t.ui + 8.))
                                            .text_color(t.c("shell-strong"))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(device.name.clone()),
                                    )
                                    .child(
                                        crate::ui::test_target(row(), "edit-device-name").child(
                                            button(
                                                t,
                                                "edit-device-name",
                                                t.setting("remote.device.rename"),
                                            )
                                            .size(px(24.))
                                            .rounded(px(6.))
                                            .justify_center()
                                            .hover(|d| d.bg(t.c("shell-hover")))
                                            .on_click(cx.listener(|app, _, window, cx| {
                                                app.edit_device_name(window, cx)
                                            }))
                                            .child(icon("Edit02Icon", 14., t.c("shell-muted"))),
                                        ),
                                    ),
                            )
                            .child(description(t, subtitle)),
                    )
                    .when(device.online, |el| {
                        el.child(
                            description(t, t.setting("remote.devices.online"))
                                .text_color(t.c("success")),
                        )
                    })
                    .when(!device.online && device.other_account, |el| {
                        el.child(status_pill(
                            t,
                            PillTone::Warning,
                            t.setting("remote.devices.otherAccount"),
                        ))
                    });
        }
        let last = device
            .last_connected_at
            .map(|at| {
                let when = format_timestamp_short(at, t);
                if device.online {
                    t.setting("remote.device.onlineSince")
                        .replace("{{time}}", &when)
                } else {
                    when
                }
            })
            .unwrap_or_else(|| t.setting("remote.device.never").into());
        let rows = self.settings.row_state();
        let session = state
            .snapshot
            .as_ref()
            .and_then(|s| s.session(&device.id))
            .cloned();
        let can_disconnect = self.live.is_some()
            && !state.is_busy()
            && device.online
            && state.snapshot.as_ref().is_some_and(|s| s.enabled);
        let disconnect_id = device.id.clone();
        let remove_id = device.id.clone();
        let remove = danger_btn(
            t,
            "device-remove",
            t.setting("remote.device.remove.button"),
            false,
            cx,
            move |app, window, cx| app.stage_revoke_hosting_device(remove_id.clone(), window, cx),
        );
        let mut details = card(t, true)
            .child(setting_row(
                t,
                "device-joined",
                rows,
                true,
                t.setting("remote.device.joined"),
                None,
                description(t, detail.joined(t)),
            ))
            .child(setting_row(
                t,
                "device-last",
                rows,
                false,
                t.setting("remote.device.lastConnected"),
                None,
                description(t, last),
            ));
        if let Some(sess) = &session {
            let mut path_parts = vec![session_via_label(t, &sess.via).to_owned()];
            if let Some(rtt) = sess.rtt {
                path_parts.push(
                    t.setting("remote.topology.ms")
                        .replace("{{ms}}", &rtt.to_string()),
                );
            }
            if let Some(addr) = sess.address.as_deref().filter(|a| !a.is_empty()) {
                path_parts.push(addr.to_owned());
            } else if let Some(relay) = sess.relay.as_deref().filter(|r| !r.is_empty()) {
                path_parts.push(relay.to_owned());
            }
            if let Some(standby) = &sess.standby {
                path_parts.push(format!(
                    "{}: {}",
                    t.setting("remote.topology.standby"),
                    session_via_label(t, &standby.via)
                ));
            }
            details = details.child(setting_row(
                t,
                "device-connection-path",
                rows,
                false,
                t.setting("remote.topology.inspector.how"),
                None,
                description(t, path_parts.join(" · ")),
            ));
        }
        if can_disconnect {
            details = details.child(setting_row(
                t,
                "device-disconnect-row",
                rows,
                false,
                t.setting("remote.topology.disconnect.confirm"),
                Some(t.setting("remote.topology.disconnect.deviceBody")),
                secondary_btn(
                    t,
                    "device-disconnect",
                    t.setting("remote.topology.disconnect.button"),
                    None,
                    cx,
                    move |app, window, cx| {
                        app.stage_disconnect_hosting_device(disconnect_id.clone(), window, cx)
                    },
                ),
            ));
        }
        page.child(identity)
            .child(details)
            .when(device.other_account, |el| {
                el.child(description(t, t.setting("remote.device.otherAccount")).mt(px(8.)))
            })
            .child(group_head(
                t,
                t.setting("remote.device.activity"),
                None,
                Some(description(t, t.setting("remote.device.days")).into_any_element()),
                None,
            ))
            .child(detail.active(t, cx))
            .child(description(t, t.setting("remote.device.activityNote")).mt(px(10.)))
            .child(card(t, false).mt(px(36.)).child(setting_row(
                t,
                "device-remove-row",
                rows,
                true,
                t.setting("remote.device.remove.name"),
                Some(t.setting("remote.device.remove.description")),
                crate::ui::test_target(row(), "device-remove").child(remove),
            )))
    }

    pub(super) fn render_remote_permissions(&self, s: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let cloud = s.cloud
            && s.relay
                .pools
                .iter()
                .any(|p| p.enabled && !p.slot.starts_with("own:"));
        let own = s
            .relay
            .pools
            .iter()
            .any(|p| p.enabled && p.slot.starts_with("own:"));
        let note = if cloud {
            t.setting("remote.discoverable.description")
        } else if own {
            t.setting("remote.discoverable.ownDescription")
        } else {
            t.setting("remote.relay.needAnyRelay")
        };
        let busy = self.live_hosts.incoming.is_busy();
        let discoverable = s.relay.discoverable;
        let toggle = switch_btn(
            t,
            "hosting-discovery",
            discoverable,
            busy || (!own && !cloud),
            cx,
            move |this, _, cx| {
                this.configure_hosting("discoverable", json!(!discoverable), None, cx)
            },
        )
        .aria_label(t.setting("remote.discoverable.name"));
        let mut page = col()
            .child(group_head(
                t,
                t.setting("remote.groups.permissions"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "remote-discoverable",
                rows,
                true,
                t.setting("remote.discoverable.name"),
                Some(note),
                toggle,
            )));
        let count = s.devices.len();
        let revision = s.revision;
        let unavailable = self.live.is_none() || busy || !s.enabled;
        let reset = danger_btn(
            t,
            "reset-hosting",
            t.setting("remote.reset.button"),
            false,
            cx,
            move |app, window, cx| {
                if unavailable {
                    return;
                }
                let body = match count {
                    0 => t.setting("remote.reset.bodyNone"),
                    1 => t.setting("remote.reset.body_one"),
                    _ => t.setting("remote.reset.body_other"),
                }
                .replace("{{count}}", &count.to_string());
                app.settings.request_confirmation(
                    t.setting("remote.reset.title"),
                    body,
                    t.setting("remote.reset.confirm"),
                    window,
                    cx,
                    move |this, _, cx| {
                        let state = &mut this.live_hosts.incoming;
                        if state.is_busy()
                            || !state
                                .snapshot
                                .as_ref()
                                .is_some_and(|s| s.enabled && s.revision == revision)
                        {
                            state.record_error("conflict".into());
                            cx.notify();
                            return;
                        }
                        this.request_hosting(
                            json!({"action":"reset","confirmed":true,"revision":revision}),
                            PendingKind::Mutation(None),
                            cx,
                        );
                    },
                );
            },
        )
        .when(unavailable, |d| d.opacity(0.5).cursor_default());
        page = page.child(card(t, false).mt(px(36.)).child(setting_row(
            t,
            "remote-reset",
            rows,
            true,
            t.setting("remote.reset.name"),
            Some(t.setting("remote.reset.description")),
            reset,
        )));
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_activity_cannot_be_attached_to_a_different_device() {
        let mut state=State{snapshot:Some(serde_json::from_value(json!({
            "revision":1,"state":"off","devices":[{"id":"id1","name":"Test","platform":"desktop"}]
        })).unwrap()),..Default::default()};
        let device = state
            .snapshot
            .as_ref()
            .unwrap()
            .device("id1")
            .unwrap()
            .clone();
        state.detail = Some(Detail {
            device,
            events: None,
            failed: false,
            edit: None,
        });
        let history = json!({"deviceId":"id1","events":[{"kind":"connected","at":12}]});
        state.accept_activity("id2", Ok(history.clone()));
        assert!(state.detail.as_ref().unwrap().events.is_none());
        state.accept_activity("id1", Ok(json!({"deviceId":"id2","events":[]})));
        assert!(state.detail.as_ref().unwrap().failed);
        state.accept_activity("id1", Ok(history));
        assert_eq!(
            state.detail.as_ref().unwrap().events.as_ref().unwrap()[0].kind,
            "connected"
        );
    }
}
