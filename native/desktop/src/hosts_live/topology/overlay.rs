//! Full-screen network topology overlay mirroring upstream `topology-overlay.tsx`:
//! header with live summary and local/fleet scope toggle, scrollable zoomed graph,
//! live path-change toast, collapsible inspector sidebar, and legend/zoom footer.
use gpui::{Context, Div, FontWeight, Role, SharedString, Window, div, prelude::*, px};

use crate::{
    Workbench,
    hosts_live::view::{button, secondary_btn},
    settings::controls::segmented,
    ui::{Theme, col, icon, row, test_target},
};

use super::{
    Scope,
    graph::{live_badge, render_topology_legend},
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.live_hosts.topology;
        if !state.open {
            return None;
        }
        let focus = state.focus.as_ref()?;
        let t = self.theme;
        let viewport = window.viewport_size();
        let width = viewport.width.as_f32();
        let height = viewport.height.as_f32();
        let narrow = width < 840.;
        let margin = if narrow { 10. } else { 24. };
        let top = crate::layout::TITLE_ROW + 8.;
        let sheet_w = width - 2. * margin - 2.;
        let sheet_h = height - top - margin - 2.;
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
                    app.live_hosts.topology.select(None, None);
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
                app.live_hosts.topology.select(None, None);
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
        let stack_header = sheet_w < 610. && scope_control.is_some();
        let header_h = if stack_header { 90. } else { 58. };
        let footer_h = 46.;
        let side_w = if side_open {
            (sheet_w - 340.).clamp(284., 340.)
        } else {
            0.
        };
        let header = row()
            .w_full()
            .flex_shrink_0()
            .min_w_0()
            .h(px(header_h))
            .px(px(if narrow { 12. } else { 22. }))
            .gap(px(12.))
            .border_b(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(t.ui + 3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-strong"))
                    .child(t.setting("remote.topology.title")),
            )
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .overflow_hidden()
                    .child(live_badge(t))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(format!("· {summary}")),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .when(stack_header, |r| r.flex_col())
                    .when_some(scope_control, |r, ctrl| r.child(ctrl))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(test_target(div(), "topo-details").child(details_btn))
                            .child(test_target(div(), "topo-close").child(close_btn)),
                    ),
            );

        let graph = self.render_topology_graph(
            &topology,
            Some((sheet_w - side_w, sheet_h - header_h - footer_h)),
            window,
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
            .on_click(cx.listener(|app, _, _, cx| {
                app.live_hosts.topology.select(None, None);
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

        let zoom_pct = format!("{}%", (state.zoom * 100.0).round() as i32);
        let zoom_controls = row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(t.c("shell-card"))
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
                    .child(test_target(div(), "topo-minus").child("−")),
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
                    .child(test_target(div(), "topo-reset").child(SharedString::from(zoom_pct))),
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
                    .child(test_target(div(), "topo-plus").child("+")),
            );

        let footer = row()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .min_h(px(footer_h))
            .gap(px(10.))
            .px(px(16.))
            .py(px(8.))
            .justify_between()
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .rounded_bl(px(16.))
            .when(!side_open, |d| d.rounded_br(px(16.)))
            .bg(t.c("shell-card"))
            .child(div().flex_1().min_w_0().child(render_topology_legend(
                t,
                &topology,
                state.show_standby,
            )))
            .child(zoom_controls);

        let canvas_pane = col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(graph_wrap)
            .child(footer);
        let main_body = if side_open {
            let inspector = col()
                .id(SharedString::from(format!(
                    "topo-inspector-{}",
                    state.selected.as_deref().unwrap_or_default()
                )))
                .overflow_y_scroll()
                .p(px(16.))
                .bg(t.c("shell-card"))
                .w(px(side_w))
                .h_full()
                .flex_shrink_0()
                .rounded_br(px(16.))
                .border_l(px(0.5))
                .border_color(t.c("border-subtle"))
                .child(
                    self.render_topology_inspector(&topology, cx)
                        .flex_shrink_0(),
                );
            row()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_stretch()
                .child(canvas_pane)
                .child(inspector)
        } else {
            canvas_pane
        };

        let sheet = col()
            .id("settings-topology-overlay")
            .role(Role::Dialog)
            .aria_label(t.setting("remote.topology.title"))
            .track_focus(focus)
            .w_full()
            .h_full()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .rounded(px(16.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(crate::ui::dialog_shadow(t))
            .overflow_hidden()
            .child(header)
            .child(main_body);

        Some(
            div()
                .absolute()
                .inset_0()
                .pt(px(top))
                .px(px(margin))
                .pb(px(margin))
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.38 } else { 0.12 }))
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
