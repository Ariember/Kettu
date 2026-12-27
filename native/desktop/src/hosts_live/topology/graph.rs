//! Compact and expanded views of the same live network.
use super::{
    layout::{Layout, Rect, columns},
    model::{
        AccountState, EndKind, FleetReport, LEGEND_ORDER, PathKind, RelayPool, RelayState, TopoEnd,
        Topology, pool_nodes, pool_relays_text, rtt_text, via_short,
    },
};
use crate::{
    Workbench,
    hosts_live::{incoming::device_platform_icon, platform_icon, view::activate_stop_button},
    settings::controls::{card, group_head, secondary_btn},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    Bounds, BoxShadow, Context, Div, FontWeight, Hsla, PathBuilder, Pixels, Stateful, Window,
    canvas, div, fill, point, prelude::*, px, size,
};
use gpui_component::tooltip::Tooltip;
use std::collections::{HashMap, HashSet};

fn end_icon_name(end: &TopoEnd) -> &'static str {
    if end.kind == EndKind::Device {
        device_platform_icon(&end.kind_or_platform)
    } else {
        platform_icon(&end.kind_or_platform)
    }
}

fn band_empty_text(t: Theme, topology: &Topology) -> &'static str {
    if topology.relays.is_empty() {
        t.setting("remote.topology.noRelays")
    } else if !topology.links.is_empty() {
        t.setting("remote.topology.allDirect")
    } else {
        t.setting("remote.topology.noneRelayed")
    }
}

fn more_relays_text(t: Theme, count: usize, whole: bool) -> String {
    let key = match (whole, !t.zh && count == 1) {
        (true, true) => "remote.topology.idleRelays_one",
        (true, false) => "remote.topology.idleRelays_other",
        (false, true) => "remote.topology.moreRelays_one",
        (false, false) => "remote.topology.moreRelays_other",
    };
    t.setting(key).replace("{{count}}", &count.to_string())
}

pub(crate) fn render_topology_legend(t: Theme, topology: &Topology, show_standby: bool) -> Div {
    let mut present: HashSet<PathKind> = topology.links.iter().map(|l| l.path).collect();
    if show_standby {
        present.extend(
            topology
                .links
                .iter()
                .filter_map(|l| l.standby.as_ref().map(|s| s.path)),
        );
    }
    let has_standby = show_standby && topology.links.iter().any(|l| l.standby.is_some());
    let mut legend = row().flex_wrap().gap(px(12.));
    for &kind in LEGEND_ORDER {
        if !present.contains(&kind) {
            continue;
        }
        legend = legend.child(
            row()
                .gap(px(5.))
                .child(
                    div()
                        .w(px(12.))
                        .h(px(2.5))
                        .rounded(px(2.))
                        .bg(t.c(kind.token())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(kind.legend_label(t)),
                ),
        );
    }
    if has_standby {
        legend = legend.child(
            row()
                .gap(px(5.))
                .child(
                    div()
                        .w(px(12.))
                        .h(px(2.))
                        .border_t(px(1.5))
                        .border_dashed()
                        .border_color(t.c("shell-faint")),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("remote.topology.legend.standby")),
                ),
        );
    }
    legend
}

pub(super) fn live_badge(t: Theme) -> Div {
    let green = t.c("topo-direct");
    row()
        .gap(px(5.))
        .flex_shrink_0()
        .child(
            row()
                .size(px(13.))
                .rounded_full()
                .bg(green.opacity(0.17))
                .justify_center()
                .child(div().size(px(7.)).rounded_full().bg(green)),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(green)
                .child(t.setting("remote.topology.live")),
        )
}

fn measure(window: &Window, font: &gpui::Font, label: &str, size: f32) -> f32 {
    let label = label.split(['\r', '\n']).next().unwrap_or_default();
    let end = label.char_indices().nth(96).map_or(label.len(), |(i, _)| i);
    let mut run = window.text_style().to_run(end);
    run.font = font.clone();
    run.font.weight = FontWeight::MEDIUM;
    window
        .text_system()
        .shape_line(label[..end].into(), px(size), &[run], None)
        .width
        .as_f32()
        .ceil()
}

fn place(el: Stateful<Div>, rect: Rect, scale: f32) -> Stateful<Div> {
    el.absolute()
        .left(px(rect.x * scale))
        .top(px(rect.y * scale))
        .w(px(rect.w * scale))
        .h(px(rect.h * scale))
}

// Paint the halo independently of the card's layout and hit target.
fn halo(t: Theme, scale: f32, radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let (spread, alpha) = if t.reduce_motion {
                (4., 0.10)
            } else {
                let now = cx.background_executor().now();
                let start = window.with_global_id("topo-pulse".into(), |id, window| {
                    window.with_element_state(id, |start, _| {
                        let start = start.unwrap_or(now);
                        (start, start)
                    })
                });
                let p = now.saturating_duration_since(start).as_secs_f32() % 2.4 / 2.4;
                window.request_animation_frame();
                (13. * (1. - (1. - p).powi(2)), 0.19 * (1. - p))
            };
            let r = px(spread * scale);
            window.paint_quad(
                fill(bounds.dilate(r), t.c("focus").opacity(alpha))
                    .corner_radii(px(radius * scale) + r),
            );
        },
    )
    .absolute()
    .inset_0()
}

fn draw_grid(window: &mut Window, bounds: Bounds<Pixels>, color: Hsla) {
    let visible = bounds.intersect(&window.content_mask().bounds);
    let start = |a: Pixels, b: Pixels| a + px(((b - a).as_f32() / 18.).floor() * 18.);
    let mut y = start(bounds.top(), visible.top());
    while y < visible.bottom() {
        let mut x = start(bounds.left(), visible.left());
        while x < visible.right() {
            window.paint_quad(
                fill(Bounds::new(point(x, y), size(px(2.), px(2.))), color).corner_radii(px(1.)),
            );
            x += px(18.);
        }
        y += px(18.);
    }
}

impl Workbench {
    pub(crate) fn render_topology_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let rows = self.settings.row_state();
        let topology = self.current_topology(super::Scope::Local);
        let expand_btn = secondary_btn(
            t,
            "hosting-topology-expand",
            t.setting("remote.topology.expand"),
            Some("ArrowExpand01Icon"),
            cx,
            |app, window, cx| app.open_topology_overlay(None, false, window, cx),
        );
        let head = group_head(
            t,
            t.setting("remote.topology.group"),
            (!topology.links.is_empty()).then_some(topology.links.len()),
            Some(
                test_target(div(), "topo-expand")
                    .child(expand_btn)
                    .into_any_element(),
            ),
            Some(t.setting("remote.topology.description")),
        );
        let graph = self.render_topology_graph(&topology, None, window, cx);
        let foot = row()
            .w_full()
            .min_w_0()
            .min_h(px(36.))
            .rounded_b(px(12.))
            .px(px(14.))
            .py(px(7.))
            .gap(px(10.))
            .border_t(px(0.5))
            .border_color(t.c("border-subtle"))
            .bg(t.c("shell-card"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(render_topology_legend(t, &topology, false)),
            )
            .child(live_badge(t));
        col()
            .w_full()
            .min_w_0()
            .child(rows.apply(
                head.id("remote-topology"),
                "remote-topology",
                t,
                true,
                t.setting("remote.topology.group"),
            ))
            .child(
                card(t, false)
                    .child(
                        div()
                            .id("topo-preview")
                            .w_full()
                            .overflow_x_scroll()
                            .child(graph),
                    )
                    .child(foot),
            )
            .child(
                div()
                    .mt(px(9.))
                    .mx(px(2.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18. * t.ui_scale()))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("remote.topology.hint")),
            )
    }

    pub(super) fn render_topology_graph(
        &self,
        topology: &Topology,
        viewport: Option<(f32, f32)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.live_hosts.topology;
        let t = self.theme;
        let compact = viewport.is_none();
        let selected = state.selected.as_deref().filter(|_| !compact);
        let standby = !compact && state.show_standby;
        let scale = t.ui_scale() * if compact { 1. } else { state.zoom };
        let (width, height) = viewport.unwrap_or((self.settings.body_width, 268. * scale));
        let cols = columns(topology, state, compact);
        let pools = pool_nodes(topology, standby);
        let hidden = topology
            .relays
            .len()
            .saturating_sub(pools.iter().map(|p| p.relays.len()).sum());
        let center = topology.self_id().and_then(|id| topology.end(id));
        let font = self.settings.ui_font();
        let text_width = |text: &str, size| measure(window, &font, text, size * scale) / scale;
        let badge = t.setting("remote.topology.thisComputer");
        let center_size = if compact { 12. } else { 14. };
        let center_w = center.map_or(0., |end| {
            (text_width(&end.name, center_size)
                + text_width(badge, 10.)
                + if compact { 83. } else { 105. })
            .clamp(
                if compact { 184. } else { 218. },
                if compact { 268. } else { 296. },
            )
        });
        let empty = cols[0].rows() == 0;
        let layout = Layout::new(
            compact,
            (width / scale).max(300.),
            height / scale,
            [cols[0].rows().max(1), cols[1].rows()],
            center_w,
            pools.len(),
            hidden > 0,
        );
        let band = layout.band;
        let mut stage = div()
            .relative()
            .flex_shrink_0()
            .w(px(layout.width * scale))
            .h(px(layout.height * scale))
            .when(compact, |d| d.rounded_t(px(12.)))
            .bg(t.c("topo-canvas"))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| draw_grid(window, bounds, t.c("topo-dots")),
                )
                .absolute()
                .inset_0(),
            );
        let mut cards = div().absolute().inset_0();
        let mut anchors = HashMap::new();
        let mut pool_anchors = HashMap::new();
        let mut cloud = div()
            .absolute()
            .left(px(band.x * scale))
            .top(px(band.y * scale))
            .w(px(band.w * scale))
            .h(px(band.h * scale))
            .rounded(px(if compact { 10. } else { 14. } * scale))
            .bg(t.c("topo-cloud"))
            .border_1()
            .border_color(t.c("topo-cloud-line"));
        let header_h = if layout.band_header > 0. {
            layout.band_header + 6.
        } else {
            band.h
        };
        let header_y = header_h / 2.;
        if !compact && (band.w >= 490. || layout.band_header > 0.) {
            cloud = cloud.child(
                row()
                    .absolute()
                    .left(px(13. * scale))
                    .top(px((header_y - 9.) * scale))
                    .h(px(18. * scale))
                    .gap(px(5. * scale))
                    .text_size(px(11. * scale))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child(icon("CloudIcon", 13. * scale, t.c("shell-muted")))
                    .child(t.setting("remote.topology.cloud")),
            );
        }
        if pools.is_empty() {
            let offset = layout.band_header;
            cloud = cloud.child(
                row()
                    .absolute()
                    .top(px(offset * scale))
                    .w_full()
                    .h(px((band.h - offset) * scale))
                    .px(px(8. * scale))
                    .justify_center()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12. * scale))
                            .text_color(t.c("shell-muted"))
                            .child(band_empty_text(t, topology)),
                    ),
            );
        }
        if hidden > 0 {
            let label = more_relays_text(t, hidden, pools.is_empty());
            let id = if compact {
                "topo-card-more-relays"
            } else {
                "topo-full-more-relays"
            };
            cloud = cloud.child(
                activate_stop_button(t, id, &label, cx, move |app, window, cx| {
                    if compact {
                        app.open_topology_overlay(None, true, window, cx);
                    } else {
                        app.live_hosts.topology.details = true;
                        app.live_hosts.topology.select(None, None);
                        cx.notify();
                    }
                })
                .absolute()
                .right(px(10. * scale))
                .top(px((header_y - 11.5) * scale))
                .h(px(23. * scale))
                .px(px(8. * scale))
                .rounded_full()
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-default"))
                .hover(|d| d.border_color(t.c("focus")))
                .child(
                    test_target(div(), id)
                        .text_size(px(11. * scale))
                        .text_color(t.c("shell-muted"))
                        .child(label),
                ),
            );
        }
        stage = stage.child(cloud);
        for (idx, (pool, rect)) in pools.iter().zip(&layout.pools).enumerate() {
            pool_anchors.insert(pool.pool, idx);
            let id = pool.id;
            let down = pool.relays.iter().any(|r| r.state == RelayState::Down);
            let accent = if down {
                t.c("topo-fail")
            } else {
                t.c(pool.pool.path_kind().token())
            };
            let title = pool.pool.title(t);
            let sub = pool_relays_text(t, &pool.relays);
            let tip = format!("{title} · {sub}");
            let node = activate_stop_button(
                t,
                (
                    if compact {
                        "topo-card-pool"
                    } else {
                        "topo-full-pool"
                    },
                    idx,
                ),
                &tip,
                cx,
                move |app, window, cx| {
                    if compact {
                        app.open_topology_overlay(Some(id.into()), true, window, cx);
                    } else {
                        app.live_hosts.topology.select(Some(id.into()), None);
                        cx.notify();
                    }
                },
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
            cards = cards.child(
                place(node, *rect, scale)
                    .px(px(8. * scale))
                    .gap(px(7. * scale))
                    .rounded(px(9. * scale))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(if selected == Some(id) {
                        accent
                    } else {
                        t.c("border-default")
                    })
                    .when(pool.idle, |d| d.border_dashed())
                    .hover(move |d| d.border_color(accent))
                    .child(
                        div()
                            .size(px(7. * scale))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(accent),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12. * scale))
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .when(!compact, |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11. * scale))
                                        .text_color(if down { accent } else { t.c("shell-muted") })
                                        .child(sub),
                                )
                            }),
                    ),
            );
        }
        if let Some(end) = center {
            anchors.insert(end.id.as_str(), (layout.center, 2));
            let subtitle = t.setting(if topology.remote_on {
                "remote.topology.tip.hostOn"
            } else {
                "remote.topology.tip.hostOff"
            });
            let id = if compact {
                "topo-card-center"
            } else {
                "topo-full-center"
            };
            let mut tip = format!("{}\n{subtitle}", end.name);
            if !topology.relays.is_empty() {
                let key = if !t.zh && topology.relays.len() == 1 {
                    "remote.topology.meta.relays_one"
                } else {
                    "remote.topology.meta.relays_other"
                };
                tip.push('\n');
                tip.push_str(
                    &t.setting(key)
                        .replace("{{count}}", &topology.relays.len().to_string()),
                );
            }
            let fleet = topology.center.is_none();
            let node_id = end.id.clone();
            let center_btn = activate_stop_button(t, id, &tip, cx, move |app, window, cx| {
                if compact {
                    app.open_topology_overlay(None, false, window, cx);
                } else {
                    app.live_hosts
                        .topology
                        .select(fleet.then(|| node_id.clone()), None);
                    app.live_hosts.topology.details = true;
                    cx.notify();
                }
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
            let radius = if compact { 13. } else { 16. };
            let accent = t.c("focus");
            let rect = layout.center;
            if !compact || !state.open {
                cards = cards.child(
                    div()
                        .absolute()
                        .left(px(rect.x * scale))
                        .top(px(rect.y * scale))
                        .w(px(rect.w * scale))
                        .h(px(rect.h * scale))
                        .child(halo(t, scale, radius)),
                );
            }
            cards = cards.child(
                place(center_btn, rect, scale)
                    .px(px(if compact { 9. } else { 14. } * scale))
                    .gap(px(if compact { 8. } else { 12. } * scale))
                    .rounded(px(radius * scale))
                    .bg(t.c("shell-card"))
                    .border(px(1.5))
                    .border_color(accent.opacity(0.65))
                    .hover(move |d| d.border_color(accent))
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(8. * scale), accent.opacity(0.16))
                            .blur_radius(px(12. * scale)),
                        BoxShadow::new(px(0.), px(4. * scale), t.c("canvas-ink").opacity(0.10))
                            .blur_radius(px(6. * scale)),
                    ])
                    .child(node_icon(t, end, if compact { 32. } else { 40. }, scale))
                    .child(
                        test_target(col(), id)
                            .flex_1()
                            .min_w_0()
                            .child(
                                row()
                                    .gap(px(5. * scale))
                                    .w_full()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(center_size * scale))
                                            .line_height(px((center_size + 4.) * scale))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(end.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(t.c("control-on-tint"))
                                            .px(px(6. * scale))
                                            .text_size(px(10. * scale))
                                            .line_height(px(17. * scale))
                                            .text_color(t.c("control-on"))
                                            .child(badge),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(if compact { 10. } else { 11. } * scale))
                                    .line_height(px(15. * scale))
                                    .text_color(t.c("shell-muted"))
                                    .child(subtitle),
                            ),
                    ),
            );
        }
        for (side, column) in cols.iter().enumerate() {
            let left = side == 0;
            if !left && column.rows() == 0 {
                continue;
            }
            let zone = if !left {
                "remote.topology.zoneOut"
            } else if topology.center.is_none() {
                "remote.topology.zoneDevices"
            } else {
                "remote.topology.zoneIn"
            };
            let align = |d: Div| {
                if left {
                    d.left(px(layout.pad * scale))
                } else {
                    d.right(px(layout.pad * scale)).text_right()
                }
            };
            cards = cards.child(
                align(div().absolute())
                    .top(px(
                        (layout.top[side] - if compact { 20. } else { 28. }) * scale
                    ))
                    .max_w(px((layout.width / 2. - layout.pad) * scale))
                    .truncate()
                    .text_size(px(10. * scale))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-muted"))
                    .child(t.setting(zone)),
            );
            if left && empty {
                let msg = t.setting(if topology.remote_on {
                    "remote.topology.empty"
                } else {
                    "remote.topology.remoteOff"
                });
                cards = cards.child(
                    align(div().absolute())
                        .top(px(layout.top[0] * scale))
                        .w(px(if layout.stacked && cols[1].rows() == 0 {
                            layout.width - 2. * layout.pad
                        } else {
                            layout.side_width
                        } * scale))
                        .text_size(px(11. * scale))
                        .line_height(px(15. * scale))
                        .text_color(t.c("shell-muted"))
                        .child(msg),
                );
            }
            for (idx, end) in column.ends.iter().enumerate() {
                let link = topology
                    .links
                    .iter()
                    .find(|l| l.from == end.id || l.to == end.id);
                let sub = if let Some(l) = link {
                    let mut parts = vec![via_short(t, &l.via).to_owned()];
                    if let Some(rtt) = rtt_text(t, l) {
                        parts.push(rtt);
                    }
                    if end.report == Some(FleetReport::Old) {
                        parts.push(t.setting("remote.topology.oldHost").to_owned());
                    }
                    parts.join(" · ")
                } else if let Some(account) = end.account {
                    match account {
                        AccountState::Available => t.setting("remote.topology.account.available"),
                        AccountState::RemoteOff => t.setting("remote.topology.account.remote_off"),
                        AccountState::Offline => t.setting("remote.topology.account.offline"),
                    }
                    .to_owned()
                } else if end.report == Some(FleetReport::Old) {
                    t.setting("remote.topology.oldHost").to_owned()
                } else if end.online {
                    t.setting("remote.topology.account.available").to_owned()
                } else {
                    t.setting("remote.topology.offline").to_owned()
                };

                let accent = link.map_or(t.c("focus"), |l| t.c(l.path.token()));
                let active = selected == Some(end.id.as_str());
                let name_size = if compact { 11. } else { 12.5 };
                let sub_size = if compact { 10. } else { 11. };
                let width = (text_width(&end.name, name_size).max(text_width(&sub, sub_size))
                    + if compact { 52. } else { 68. })
                .max(116.);
                let rect = layout.node(side, idx, width);
                anchors.insert(end.id.as_str(), (rect, side));
                let tip = format!("{}\n{sub}", end.name);
                let node_id = end.id.clone();
                let id = if left { "topo-left" } else { "topo-right" };
                let btn = activate_stop_button(t, (id, idx), &tip, cx, move |app, window, cx| {
                    if compact {
                        app.open_topology_overlay(Some(node_id.clone()), true, window, cx);
                    } else {
                        app.live_hosts.topology.select(Some(node_id.clone()), None);
                        cx.notify();
                    }
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
                let offline = !end.online && link.is_none();
                cards = cards.child(
                    place(btn, rect, scale)
                        .px(px(if compact { 7. } else { 10. } * scale))
                        .gap(px(if compact { 7. } else { 10. } * scale))
                        .rounded(px(if compact { 10. } else { 13. } * scale))
                        .bg(t.c("shell-card"))
                        .border_1()
                        .border_color(if active {
                            accent
                        } else {
                            t.c("border-default")
                        })
                        .when(end.account.is_some(), |d| d.border_dashed())
                        .when(offline && !active, |d| d.opacity(0.62))
                        .hover(move |d| d.border_color(accent).opacity(1.))
                        .child(node_icon(t, end, if compact { 24. } else { 32. }, scale))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(name_size * scale))
                                        .line_height(px((name_size + 4.) * scale))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(end.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(sub_size * scale))
                                        .line_height(px((sub_size + 4.) * scale))
                                        .text_color(t.c("shell-muted"))
                                        .child(sub),
                                ),
                        ),
                );
            }
            if column.more == 0 {
                continue;
            }
            let key = match (column.expanded, column.offline, !t.zh && column.more == 1) {
                (true, _, _) => "remote.topology.fold",
                (_, true, true) => "remote.topology.offlineCount_one",
                (_, true, false) => "remote.topology.offlineCount_other",
                (_, false, true) => "remote.topology.more_one",
                (_, false, false) => "remote.topology.more_other",
            };
            let label = t
                .setting(key)
                .replace("{{count}}", &column.more.to_string());
            let id = match (compact, left) {
                (true, true) => "topo-card-left-more",
                (true, false) => "topo-card-right-more",
                (false, true) => "topo-full-left-more",
                (false, false) => "topo-full-right-more",
            };
            let y = layout.top[side] + column.ends.len() as f32 * layout.step[side] + 4.;
            cards = cards.child(
                activate_stop_button(t, id, &label, cx, move |app, window, cx| {
                    if compact {
                        app.open_topology_overlay(None, false, window, cx);
                    }
                    let s = &mut app.live_hosts.topology;
                    if left {
                        s.unfolded_left = compact || !s.unfolded_left;
                    } else {
                        s.unfolded_right = compact || !s.unfolded_right;
                    }
                    cx.notify();
                })
                .absolute()
                .when(left, |d| d.left(px(layout.pad * scale)))
                .when(!left, |d| d.right(px(layout.pad * scale)))
                .top(px(y * scale))
                .h(px(23. * scale))
                .px(px(8. * scale))
                .rounded_full()
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-default"))
                .hover(|d| d.border_color(t.c("focus")))
                .child(
                    test_target(div(), id)
                        .text_size(px(11. * scale))
                        .text_color(t.c("shell-muted"))
                        .child(label),
                ),
            );
        }
        let edges = paths(
            topology,
            &layout,
            &anchors,
            &pool_anchors,
            selected,
            standby,
            t,
        );
        stage
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        for edge in &edges {
                            edge.paint(window, bounds, scale);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(cards)
    }
}

fn node_icon(t: Theme, end: &TopoEnd, side: f32, scale: f32) -> Div {
    let dot = if end.account == Some(AccountState::RemoteOff) {
        t.c("settings-warn-ink")
    } else if end.online {
        t.c("topo-direct")
    } else {
        t.c("shell-faint")
    };
    let (bg, ink) = if end.is_self {
        (t.c("shell-ink"), t.c("shell-card"))
    } else {
        (t.c("bg-subtle"), t.c("shell-ink"))
    };
    row()
        .relative()
        .size(px(side * scale))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(side * 0.27 * scale))
        .bg(bg)
        .child(icon(end_icon_name(end), side * 0.50 * scale, ink))
        .child(
            div()
                .absolute()
                .right(px(-3. * scale))
                .bottom(px(-3. * scale))
                .size(px(side.clamp(24., 36.) * 0.37 * scale))
                .rounded_full()
                .bg(dot)
                .border(px(2. * scale))
                .border_color(t.c("shell-card")),
        )
}

// Paths turn in the space below the cloud and beside each column, keeping lower
// devices reachable without drawing through the ones above them.
struct Path {
    points: Vec<(f32, f32)>,
    color: Hsla,
    dashed: bool,
    hot: bool,
}

impl Path {
    fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>, scale: f32) {
        let at = |(x, y): (f32, f32)| bounds.origin + point(px(x * scale), px(y * scale));
        let mut pen = PathBuilder::stroke(px((if self.hot {
            2.4
        } else if self.dashed {
            1.35
        } else {
            1.8
        }) * scale));
        if self.dashed {
            pen = pen.dash_array(&[px(5. * scale), px(4. * scale)]);
        }
        pen.move_to(at(self.points[0]));
        for turn in self.points.windows(3) {
            let (x, y) = turn[1];
            let toward = |(a, b): (f32, f32)| {
                let r = (12. / (x - a).hypot(y - b)).min(0.5);
                at((x + (a - x) * r, y + (b - y) * r))
            };
            pen.line_to(toward(turn[0]));
            pen.curve_to(toward(turn[2]), at(turn[1]));
        }
        pen.line_to(at(*self.points.last().unwrap()));
        if let Ok(path) = pen.build() {
            window.paint_path(path, self.color);
        }
    }
}

fn paths(
    topology: &Topology,
    layout: &Layout,
    anchors: &HashMap<&str, (Rect, usize)>,
    pools: &HashMap<RelayPool, usize>,
    selected: Option<&str>,
    standby: bool,
    t: Theme,
) -> Vec<Path> {
    let selected_pool = selected
        .and_then(|s| RelayPool::from_node_id(s).or_else(|| topology.relay(s).map(|r| r.pool)));
    let mut paths = Vec::new();
    for link in &topology.links {
        let (Some(&a), Some(&b)) = (
            anchors.get(link.from.as_str()),
            anchors.get(link.to.as_str()),
        ) else {
            continue;
        };
        let mut add = |kind: PathKind, relay_id: Option<&str>, dashed: bool| {
            let relay = relay_id.and_then(|id| topology.relay(id));
            let pool = relay.and_then(|r| pools.get(&r.pool));
            let hot = selected.is_some_and(|id| {
                id == link.from
                    || id == link.to
                    || relay.is_some_and(|r| Some(r.pool) == selected_pool)
            });
            let token = if relay.is_some_and(|r| r.state == RelayState::Down) {
                "topo-fail"
            } else {
                kind.token()
            };
            let alpha = if !hot && selected.is_some() {
                0.2
            } else if dashed {
                0.58
            } else {
                0.9
            };
            let mut push = |points: Vec<_>| {
                paths.push(Path {
                    points,
                    color: t.c(token).opacity(alpha),
                    dashed,
                    hot,
                })
            };
            let offset = if dashed { 5. } else { 0. };
            let port = |rect: Rect, side: usize| {
                (
                    if side == 0 { rect.x + rect.w } else { rect.x },
                    rect.mid_y() + offset,
                )
            };
            if let Some(&index) = pool {
                let pool = layout.pools[index];
                let track = index as f32 - (layout.pools.len() - 1) as f32 * 0.5;
                let lane = layout.band.bottom() + 16. + track * 6.;
                let mut hub = vec![(pool.mid_x(), pool.bottom())];
                if pool.bottom() + pool.h < layout.band.bottom() {
                    let x = pool.x - 4.;
                    hub.extend([
                        (pool.mid_x(), pool.bottom() + 4.),
                        (x, pool.bottom() + 4.),
                        (x, lane),
                    ]);
                } else {
                    hub.push((pool.mid_x(), lane));
                }
                for (rect, side) in [a, b] {
                    let mut line = hub.clone();
                    if side == 2 {
                        let x = rect.mid_x() + track * 10. + offset;
                        line.extend([(x, lane), (x, rect.y)]);
                    } else {
                        let x = layout.gutters[side] + track * 5. + offset * 0.5;
                        let end = port(rect, side);
                        line.extend([(x, lane), (x, end.1), end]);
                    }
                    push(line);
                }
            } else if a.1 == 2 || b.1 == 2 {
                let (rect, side) = if a.1 == 2 { b } else { a };
                let start = port(rect, side);
                let x = layout.gutters[side] - offset;
                let center = layout.center;
                let end = if layout.stacked {
                    (x, center.y)
                } else {
                    (
                        if side == 0 {
                            center.x
                        } else {
                            center.x + center.w
                        },
                        center.mid_y() + offset,
                    )
                };
                push(vec![start, (x, start.1), (x, end.1), end]);
            } else {
                let start = port(a.0, a.1);
                let end = port(b.0, b.1);
                let x = layout.gutters[a.1] - offset;
                let y = layout.gutters[b.1] - offset;
                if a.1 == b.1 {
                    push(vec![start, (x, start.1), (x, end.1), end]);
                } else {
                    let lane = layout.band.bottom() + 34. + offset;
                    push(vec![
                        start,
                        (x, start.1),
                        (x, lane),
                        (y, lane),
                        (y, end.1),
                        end,
                    ]);
                }
            }
        };
        add(link.path, link.relay_id.as_deref(), false);
        if standby {
            if let Some(st) = &link.standby {
                add(st.path, st.relay_id.as_deref(), true);
            }
            if let Some(signal) = link.signal_relay_id.as_deref()
                && link.standby.as_ref().and_then(|st| st.relay_id.as_deref()) != Some(signal)
                && let Some(relay) = topology.relay(signal)
            {
                add(relay.pool.path_kind(), Some(signal), true);
            }
        }
    }
    paths.sort_by_key(|edge| (edge.hot, !edge.dashed));
    paths
}

#[cfg(test)]
mod tests {
    use super::super::{Scope, model::build_topology};
    use super::*;

    #[test]
    fn topology_separates_relay_paths_from_each_other_and_from_direct_links() {
        let snapshot = serde_json::from_value(serde_json::json!({
            "revision": 1, "enabled": true, "state": "listening",
            "devices": [
                {"id":"a", "name":"Phone", "platform":"ios", "online":true},
                {"id":"b", "name":"Tablet", "platform":"android", "online":true}
            ],
            "sessions": [
                {"device":"a","via":"official-relay","relay":"Orbit"},
                {"device":"b","via":"lan-direct","standby":{"via":"community-relay","relay":"Moon"}}
            ]
        }))
        .unwrap();
        let topology = build_topology(Some(&snapshot), None, Scope::Local, "Desktop", "win32");
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        for width in [380., 1280.] {
            let layout = Layout::new(false, width, 720., [2, 0], 244., 2, false);
            let a = layout.node(0, 0, 140.);
            let b = layout.node(0, 1, 156.);
            let anchors = HashMap::from([
                ("computer:local", (layout.center, 2)),
                ("device:a", (a, 0)),
                ("device:b", (b, 0)),
            ]);
            let pools = HashMap::from([(RelayPool::Official, 0), (RelayPool::Community, 1)]);
            let active = paths(&topology, &layout, &anchors, &pools, None, false, t);
            assert_eq!(active.len(), 3);
            assert!(active.iter().all(|p| !p.dashed));
            assert!(
                active
                    .iter()
                    .any(|p| p.points.first() == Some(&(b.x + b.w, b.mid_y())))
            );
            let all = paths(
                &topology,
                &layout,
                &anchors,
                &pools,
                Some("device:b"),
                true,
                t,
            );
            assert_eq!(all.iter().filter(|p| p.dashed && p.hot).count(), 2);
            let ports: Vec<_> = all
                .iter()
                .filter_map(|p| p.points.last())
                .filter(|(_, y)| *y == layout.center.y)
                .collect();
            assert_eq!(ports.len(), if layout.stacked { 3 } else { 2 });
            assert_ne!(ports[0].0, ports[1].0);
        }
    }
}
