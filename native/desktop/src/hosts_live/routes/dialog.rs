use gpui::{Context, Div, FontWeight, Role, div, prelude::*, px};
use serde_json::json;

use super::{Editor, MAX_ADDRESSES, Node};
use crate::{
    Workbench,
    hosts_live::{
        safe_error_message,
        view::{button, styled_input},
    },
    settings::{
        SubPage,
        controls::{ghost_btn, primary_btn, secondary_btn},
    },
    ui::{Theme, col, icon, row, test_target},
};

fn note(t: Theme, label: impl Into<String>) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(t.c("text-secondary"))
        .child(label.into())
}

impl Workbench {
    pub(crate) fn host_route_dialog(&self, cx: &mut Context<Self>) -> Option<Div> {
        let d = self.live_hosts.route_dialog.as_ref()?;
        let t = self.theme;
        let s = self.live_hosts.snapshot.as_ref()?;
        let busy = self.live_hosts.is_busy();
        let (title, desc, mut body, actions) = if let Some(edit) = &d.addresses {
            let host = s.host(&edit.id);
            let name = host.map_or("", |h| h.name.as_str());
            let editing =
                matches!(&self.settings.subpage,Some(SubPage::HostDetail(id)) if id==&edit.id);
            let stale = !editing
                || !host.is_some_and(|h| {
                    !h.is_ssh && !h.is_removed() && edit.original == h.direct_addresses
                });
            let disabled = stale || busy || edit.items.is_empty() || edit.items == edit.original;
            let save = primary_btn(
                t,
                "save-addresses",
                t.setting("hosts.page.save"),
                None,
                cx,
                move |this, _, cx| {
                    if !disabled {
                        this.save_computer_addresses(cx)
                    }
                },
            )
            .when(disabled, |el| el.opacity(0.5).cursor_default());
            let actions = row()
                .justify_end()
                .gap(px(8.))
                .child(ghost_btn(
                    t,
                    "cancel-edit-addresses",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, window, cx| {
                        this.close_route_dialog(window, cx);
                    },
                ))
                .child(test_target(row(), "save-addresses").child(save));
            let body = if stale {
                col().child(
                    note(
                        t,
                        if host.is_none() {
                            t.setting("hosts.page.gone")
                        } else {
                            safe_error_message(t, "conflict")
                        },
                    )
                    .text_color(t.c("danger")),
                )
            } else {
                self.address_form(edit, cx)
            };
            (
                t.setting("hosts.page.editTitle").replace("{{name}}", name),
                t.setting("hosts.page.editBody"),
                body,
                actions,
            )
        } else if d.overrides {
            (
                t.setting("remote.relay.overrides.dialogTitle").to_owned(),
                t.setting("remote.relay.overrides.dialogDescription"),
                self.relay_override_groups(s, cx),
                row().justify_end().child(primary_btn(
                    t,
                    "close-relay-overrides",
                    t.setting("hosts.add.done"),
                    None,
                    cx,
                    |app, window, cx| {
                        app.close_route_dialog(window, cx);
                    },
                )),
            )
        } else {
            let measure = self.measure_relay_nodes(s.revision, true, cx);
            (
                t.setting("hosts.relayNodes.modalTitle").to_owned(),
                t.setting("hosts.relayNodes.modalDescription"),
                self.relay_nodes_list(
                    &s.relay_nodes,
                    s.relay_preference_unavailable,
                    s.revision,
                    cx,
                ),
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(measure)
                    .child(secondary_btn(
                        t,
                        "close-node-choice",
                        t.tr("Done", "完成"),
                        None,
                        cx,
                        |app, window, cx| {
                            app.close_route_dialog(window, cx);
                        },
                    )),
            )
        };
        if let Some(err) = self.live_hosts.last_error.as_deref() {
            body = body.child(note(t, safe_error_message(t, err)).text_color(t.c("danger")));
        }
        let close = button(t, "close-host-route", t.tr("Close", "关闭"))
            .size(px(26.))
            .justify_center()
            .rounded(px(7.))
            .hover(|el| el.bg(t.c("shell-hover")))
            .on_click(cx.listener(|app, _, window, cx| {
                app.close_route_dialog(window, cx);
            }))
            .child(icon("Cancel01Icon", 16., t.c("shell-muted")));
        let panel = col()
            .id("host-route-dialog")
            .role(Role::Dialog)
            .track_focus(&d.focus)
            .aria_label(title.clone())
            .w_full()
            .max_w(px(if d.overrides { 560. } else { 472. }))
            .max_h_full()
            .bg(t.c("popover"))
            .rounded(px(16.))
            .shadow(crate::ui::dialog_shadow(t))
            .p(px(20.))
            .gap(px(16.))
            .child(
                col()
                    .gap(px(4.))
                    .flex_shrink_0()
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(t.ui + 3.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(close),
                    )
                    .child(note(t, desc)),
            )
            .child(body.id("host-routes-body").min_h_0().overflow_y_scroll())
            .child(actions.flex_shrink_0());
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
                .child(
                    div()
                        .id("host-routes-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(cx.listener(|app, _, window, cx| {
                            app.close_route_dialog(window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        })),
                )
                .child(panel.occlude()),
        )
    }

    fn address_form(&self, edit: &Editor, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_hosts.is_busy();
        let mut body = col().gap(px(8.));
        for (index, address) in edit.items.iter().enumerate() {
            let label = t
                .setting("remote.direct.own.remove")
                .replace("{{address}}", address);
            let remove = button(t, ("delete-address", index), &label)
                .size(px(26.))
                .justify_center()
                .rounded(px(6.))
                .when(!busy, |el| {
                    el.hover(|el| el.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if app.live_hosts.is_busy() {
                                return;
                            }
                            if let Some(edit) = app
                                .live_hosts
                                .route_dialog
                                .as_mut()
                                .and_then(|d| d.addresses.as_mut())
                                && index < edit.items.len()
                            {
                                edit.items.remove(index);
                                edit.problem = None;
                                cx.notify();
                            }
                        }))
                })
                .child(icon("Cancel01Icon", 14., t.c("shell-muted")));
            body = body.child(
                row()
                    .flex_shrink_0()
                    .py(px(5.))
                    .px(px(8.))
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(t.ui))
                            .child(address.clone()),
                    )
                    .child(test_target(row(), &format!("delete-address-{index}")).child(remove)),
            );
        }
        if edit.items.len() < MAX_ADDRESSES {
            let disabled = busy || edit.input.read(cx).value().trim().is_empty();
            body = body.child(
                row()
                    .gap(px(8.))
                    .flex_shrink_0()
                    .child(
                        styled_input(t, &edit.input, true, edit.problem.is_some())
                            .h(px(32.))
                            .flex_1()
                            .min_w_0()
                            .id("host-address-input")
                            .aria_label(t.setting("remote.direct.own.label")),
                    )
                    .child(
                        secondary_btn(
                            t,
                            "add-computer-address",
                            t.setting("remote.direct.own.add"),
                            None,
                            cx,
                            move |app, window, cx| {
                                if !disabled {
                                    app.add_computer_address(window, cx)
                                }
                            },
                        )
                        .when(disabled, |el| el.opacity(0.5).cursor_default()),
                    ),
            );
        }
        if let Some(key) = edit.problem {
            let plain = ["<strong>", "</strong>", "<code>", "</code>"]
                .iter()
                .fold(t.setting(key).to_owned(), |s, tag| s.replace(tag, ""));
            body = body.child(note(t, plain).text_color(t.c("danger")));
        }
        body
    }

    pub(super) fn measure_relay_nodes(
        &self,
        revision: u64,
        modal: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let busy = self.live_hosts.is_busy();
        let id = if modal {
            "time-client-relays-modal"
        } else {
            "time-client-relays"
        };
        let label = t.setting(if modal {
            "hosts.relayNodes.reprobe"
        } else {
            "remote.relay.measure"
        });
        secondary_btn(t, id, label, Some("RefreshIcon"), cx, move |app, _, cx| {
            if !busy {
                app.send_route_change(
                    json!({"action":"measureNodes","expectedRevision":revision}),
                    false,
                    cx,
                )
            }
        })
        .when(busy, |el| el.opacity(0.5).cursor_default())
    }

    fn relay_nodes_list(
        &self,
        nodes: &[Node],
        unavailable: bool,
        revision: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut body = col().gap(px(6.));
        if nodes.is_empty() {
            return body.child(note(t, t.setting("hosts.relayNodes.unavailableNote")));
        }
        if unavailable {
            body = body.child(note(t, t.setting("hosts.relayNodes.unavailableNote")));
        }
        let busy = self.live_hosts.is_busy();
        let auto = !nodes.iter().any(|n| n.preferred);
        let choice = button(
            t,
            "client-relay-auto",
            t.setting("hosts.relayNodes.auto.name"),
        )
        .gap(px(10.))
        .w_full()
        .p(px(10.))
        .rounded(px(8.))
        .when(!busy, |el| {
            el.hover(|s| s.bg(t.c("shell-hover"))).on_click(
                cx.listener(move |app, _, _, cx| app.choose_relay_node(revision, None, cx)),
            )
        })
        .child(
            col()
                .flex_1()
                .gap(px(4.))
                .child(t.setting("hosts.relayNodes.auto.name"))
                .child(note(t, t.setting("hosts.relayNodes.auto.description"))),
        )
        .child(crate::settings::controls::status_pill(
            t,
            crate::settings::controls::PillTone::Accent,
            t.setting("hosts.relayNodes.recommended"),
        ))
        .when(auto, |el| {
            el.child(icon("Tick02Icon", 16., t.c("shell-ink")))
        });
        body = body.child(choice);
        for official in [true, false] {
            let mut first = true;
            for (i, node) in nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| (n.kind == "official") == official)
            {
                if first {
                    body = body.child(
                        note(
                            t,
                            t.setting(if official {
                                "hosts.relayNodes.officialGroupLabel"
                            } else {
                                "hosts.relayNodes.communityGroupLabel"
                            }),
                        )
                        .mt(px(8.)),
                    );
                    first = false;
                }
                let id = node.id.clone();
                let label = node.label(t);
                let entry = button(t, ("client-relay-node", i), &label)
                    .gap(px(8.))
                    .w_full()
                    .p(px(10.))
                    .rounded(px(8.))
                    .when(!busy, |el| {
                        el.hover(|el| el.bg(t.c("shell-hover")))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.choose_relay_node(revision, Some(&id), cx)
                            }))
                    })
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        note(
                            t,
                            t.setting(if node.active {
                                "hosts.relayNodes.state.inUse"
                            } else {
                                "hosts.relayNodes.state.standby"
                            }),
                        )
                        .when(node.active, |el| el.text_color(t.c("success"))),
                    )
                    .when_some(node.rtt, |el, ms| {
                        el.child(note(
                            t,
                            t.setting("remote.relay.rtt")
                                .replace("{{ms}}", &ms.to_string()),
                        ))
                    })
                    .when(node.preferred, |el| {
                        el.child(icon("Tick02Icon", 16., t.c("shell-ink")))
                    });
                body =
                    body.child(test_target(row(), &format!("client-relay-node-{i}")).child(entry));
            }
        }
        body.child(note(t, t.setting("hosts.relayNodes.modalPerHostNote")))
    }
}
