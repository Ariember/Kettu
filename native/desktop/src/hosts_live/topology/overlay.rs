//! Full-screen network topology overlay mirroring upstream `topology-overlay.tsx`:
//! header with live summary and local/fleet scope toggle, scrollable zoomed graph,
//! live path-change toast, collapsible inspector sidebar, and legend/zoom footer.
use gpui::{Context, Div, FontWeight, Role, SharedString, Window, div, prelude::*, px};

use crate::{
    Workbench,
    hosts_live::view::{button, secondary_btn},
    settings::controls::segmented,
    ui::{Theme, col, icon, row},
};

use super::{
    Scope,
    graph::render_topology_legend,
    model::{EndKind, Topology},
};

fn summary_text(t: Theme, topology: &Topology, scope: Scope) -> String {
    let mut parts: Vec<String> = Vec::new();
    if scope == Scope::Fleet {
        let computers = topology
            .ends
            .iter()
            .filter(|e| e.kind == EndKind::Computer && e.account.is_none())
            .count();
        let key = if !t.zh && computers == 1 {
            "remote.topology.summary.computers_one"
        } else {
            "remote.topology.summary.computers_other"
        };
        parts.push(t.setting(key).replace("{{count}}", &computers.to_string()));
        let devices_on = topology
            .ends
            .iter()
            .filter(|e| e.kind == EndKind::Device && e.online)
            .count();
        if devices_on > 0 {
            let key = if !t.zh && devices_on == 1 {
                "remote.topology.summary.devices_one"
            } else {
                "remote.topology.summary.devices_other"
            };
            parts.push(t.setting(key).replace("{{count}}", &devices_on.to_string()));
        }
    } else {
        if let Some(center) = topology.center.as_deref().and_then(|id| topology.end(id)) {
            parts.push(center.name.clone());
        }
        let devices_in = topology
            .links
            .iter()
            .filter(|l| Some(l.to.as_str()) == topology.center.as_deref())
            .count();
        if devices_in > 0 {
            let key = if !t.zh && devices_in == 1 {
                "remote.topology.summary.devicesIn_one"
            } else {
                "remote.topology.summary.devicesIn_other"
            };
            parts.push(t.setting(key).replace("{{count}}", &devices_in.to_string()));
        }
        let computers_out = topology
            .links
            .iter()
            .filter(|l| Some(l.from.as_str()) == topology.center.as_deref())
            .count();
        if computers_out > 0 {
            let key = if !t.zh && computers_out == 1 {
                "remote.topology.summary.computersOut_one"
            } else {
                "remote.topology.summary.computersOut_other"
            };
            parts.push(
                t.setting(key)
                    .replace("{{count}}", &computers_out.to_string()),
            );
        }
    }
    parts.join(" · ")
}

impl Workbench {
    pub(super) fn render_topology_overlay(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.live_hosts.topology;
        if !state.open {
            return None;
        }
        let focus = state.focus.as_ref()?;
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let topology = self.current_topology(state.scope);
        let side_open = state.side_open();
        let has_others = self
            .live_hosts
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.hosts.is_empty());

        let scope_control = has_others.then(|| {
            let current = match state.scope {
                Scope::Local => "local",
                Scope::Fleet => "fleet",
            };
            segmented(
                t,
                "topo-scope-switch",
                current,
                &[
                    ("local", t.setting("remote.topology.scope.local")),
                    ("fleet", t.setting("remote.topology.scope.fleet")),
                ],
                cx,
                |app, value, _, cx| {
                    app.live_hosts.topology.scope = if value == "fleet" {
                        Scope::Fleet
                    } else {
                        Scope::Local
                    };
                    app.live_hosts.topology.selected = None;
                    app.live_hosts.topology.last_topology = None;
                    app.sync_fleet_topology(cx);
                    cx.notify();
                },
            )
        });

        let details_btn = secondary_btn(
            t,
            "topo-overlay-details",
            t.setting(if side_open {
                "remote.topology.hideDetails"
            } else {
                "remote.topology.viewDetails"
            }),
            Some("SidebarRightIcon"),
            cx,
            move |app, _, cx| {
                app.live_hosts.topology.details = !side_open;
                app.live_hosts.topology.selected = None;
                cx.notify();
            },
        );

        let close_btn = button(t, "topo-overlay-close", t.setting("remote.topology.close"))
            .size(px(28.))
            .justify_center()
            .rounded(px(7.))
            .hover(|d| d.bg(t.c("shell-hover")))
            .on_click(cx.listener(|app, _, window, cx| {
                app.close_topology_overlay(window, cx);
            }))
            .child(icon("Cancel01Icon", 16., t.c("shell-muted")));

        let summary = summary_text(t, &topology, state.scope);
        let header = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(10.))
            .px(px(16.))
            .py(px(12.))
            .border_b(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .flex_1()
                    .min_w(px(180.))
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(t.ui + 2.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(t.setting("remote.topology.title")),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded_full().bg(t.c("topo-direct")))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(SharedString::from(format!(
                                        "{} · {}",
                                        t.setting("remote.topology.live"),
                                        summary
                                    ))),
                            ),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .when_some(scope_control, |el, ctrl| el.child(ctrl))
                    .child(details_btn)
                    .child(close_btn),
            );

        let graph = self.render_topology_graph(
            &topology,
            false,
            state.zoom,
            state.show_standby,
            state.selected.as_deref(),
            narrow,
            cx,
        );
        let mut graph_wrap = div()
            .id("topo-overlay-stage")
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_scroll()
            .bg(t.c("topo-canvas"))
            .p(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|app, _, _, cx| {
                app.live_hosts.topology.selected = None;
                cx.notify();
            }))
            .child(graph);

        if let Some(toast) = &state.toast {
            let accent = toast
                .kind
                .map(|k| t.c(k.token()))
                .unwrap_or_else(|| t.c("topo-fail"));
            let glyph = if toast.kind.is_some() {
                "Exchange01Icon"
            } else {
                "Alert02Icon"
            };
            graph_wrap = graph_wrap.child(
                row()
                    .id("topo-overlay-toast")
                    .absolute()
                    .left(px(16.))
                    .bottom(px(14.))
                    .max_w(px(460.))
                    .px(px(12.))
                    .py(px(9.))
                    .gap(px(8.))
                    .rounded(px(10.))
                    .bg(t.c("popover"))
                    .border_1()
                    .border_color(accent)
                    .shadow(crate::ui::dialog_shadow(t))
                    .child(icon(glyph, 16., accent))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(toast.title.clone())),
                            )
                            .when_some(toast.text.clone(), |el, txt| {
                                el.child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(SharedString::from(txt)),
                                )
                            }),
                    )
                    .child(
                        button(t, "topo-toast-close", t.setting("remote.topology.close"))
                            .size(px(22.))
                            .justify_center()
                            .rounded(px(5.))
                            .hover(|d| d.bg(t.c("shell-hover")))
                            .on_click(cx.listener(|app, _, _, cx| {
                                cx.stop_propagation();
                                app.live_hosts.topology.toast = None;
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 13., t.c("shell-muted"))),
                    ),
            );
        }

        let main_body = if side_open {
            let inspector = col()
                .id("topo-overlay-inspector")
                .overflow_y_scroll()
                .p(px(14.))
                .bg(t.c("shell-card"))
                .when(narrow, |d| {
                    d.w_full()
                        .max_h(px(280.))
                        .border_t(px(0.5))
                        .border_color(t.c("border-subtle"))
                })
                .when(!narrow, |d| {
                    d.w(px(340.))
                        .h_full()
                        .flex_shrink_0()
                        .border_l(px(0.5))
                        .border_color(t.c("border-subtle"))
                })
                .child(self.render_topology_inspector(&topology, cx));
            if narrow {
                col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(graph_wrap)
                    .child(inspector)
            } else {
                row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_stretch()
                    .child(graph_wrap)
                    .child(inspector)
            }
        } else {
            col().flex_1().min_h_0().w_full().child(graph_wrap)
        };

        let zoom_pct = format!("{}%", (state.zoom * 100.0).round() as i32);
        let zoom_controls = row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                button(t, "topo-zoom-out", t.setting("remote.topology.zoomOut"))
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(6.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink"))
                    .hover(|d| d.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.live_hosts.topology.zoom_by(-0.1);
                        cx.notify();
                    }))
                    .child("−"),
            )
            .child(
                button(t, "topo-zoom-reset", &zoom_pct)
                    .h(px(24.))
                    .px(px(6.))
                    .justify_center()
                    .rounded(px(6.))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .hover(|d| d.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.live_hosts.topology.reset_zoom();
                        cx.notify();
                    }))
                    .child(SharedString::from(zoom_pct)),
            )
            .child(
                button(t, "topo-zoom-in", t.setting("remote.topology.zoomIn"))
                    .size(px(24.))
                    .justify_center()
                    .rounded(px(6.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink"))
                    .hover(|d| d.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.live_hosts.topology.zoom_by(0.1);
                        cx.notify();
                    }))
                    .child("+"),
            );

        let footer = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(10.))
            .px(px(16.))
            .py(px(10.))
            .justify_between()
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .bg(t.c("shell-card"))
            .child(div().flex_1().min_w_0().child(render_topology_legend(
                t,
                &topology,
                state.show_standby,
            )))
            .child(zoom_controls);

        let sheet = col()
            .id("settings-topology-overlay")
            .role(Role::Dialog)
            .aria_label(t.setting("remote.topology.title"))
            .track_focus(focus)
            .w_full()
            .h_full()
            .max_w(px(1240.))
            .max_h(px(860.))
            .rounded(px(16.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(crate::ui::dialog_shadow(t))
            .overflow_hidden()
            .child(header)
            .child(main_body)
            .child(footer);

        Some(
            div()
                .absolute()
                .inset_0()
                .p(px(if narrow { 10. } else { 24. }))
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.52 } else { 0.28 }))
                .child(
                    div()
                        .id("settings-topology-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(cx.listener(|app, _, window, cx| {
                            app.close_topology_overlay(window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        })),
                )
                .child(sheet.occlude()),
        )
    }
}
