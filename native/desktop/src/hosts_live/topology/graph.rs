//! Visual node-flow topology graph rendered with GPUI `canvas` Bezier edges and
//! interactive node cards (cloud relay band, inbound devices, center computer,
//! outbound & account computers, and color-coded legend).
use std::collections::{HashMap, HashSet};

use gpui::{
    Bounds, Context, Div, FontWeight, Hsla, PathBuilder, Pixels, SharedString, canvas, div, point,
    prelude::*, px,
};

use crate::{
    Workbench,
    hosts_live::{
        incoming::{Snapshot as IncomingSnapshot, device_platform_icon},
        platform_icon,
        view::button,
    },
    settings::controls::{card, group_head, secondary_btn},
    ui::{Theme, col, icon, row},
};

use super::model::{
    AccountState, EndKind, FleetReport, LEGEND_ORDER, PathKind, PoolNode, RelayPool, RelayState,
    TopoEnd, Topology, pool_nodes, pool_relays_text, rtt_text, via_short,
};

#[derive(Clone, Copy)]
struct NodeAnchor {
    left: f32,
    right: f32,
    mid_y: f32,
    top_x: f32,
    top_y: f32,
}

#[derive(Clone)]
struct PaintedEdge {
    x1: f32,
    y1: f32,
    mid_x: Option<f32>,
    mid_y: Option<f32>,
    x2: f32,
    y2: f32,
    color: Hsla,
    dashed: bool,
    hot: bool,
    dimmed: bool,
}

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
    for relay in &topology.relays {
        present.insert(relay.pool.path_kind());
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

fn live_badge(t: Theme) -> Div {
    row()
        .gap(px(5.))
        .flex_shrink_0()
        .child(div().size(px(6.)).rounded_full().bg(t.c("topo-direct")))
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-muted"))
                .child(t.setting("remote.topology.live")),
        )
}

fn paint_edge(window: &mut gpui::Window, ox: f32, oy: f32, edge: &PaintedEdge) {
    let alpha = if edge.dimmed {
        0.22
    } else if edge.dashed {
        0.68
    } else {
        0.92
    };
    let stroke_w = if edge.hot {
        2.3
    } else if edge.dashed {
        1.35
    } else {
        1.7
    };
    let color = edge.color.opacity(alpha);
    let mut pb = PathBuilder::stroke(px(stroke_w));
    if edge.dashed {
        pb = pb.dash_array(&[px(5.), px(4.)]);
    }
    pb.move_to(point(px(ox + edge.x1), px(oy + edge.y1)));
    if let (Some(mx), Some(my)) = (edge.mid_x, edge.mid_y) {
        pb.cubic_bezier_to(
            point(px(ox + mx), px(oy + my)),
            point(px(ox + edge.x1), px(oy + my + (edge.y1 - my) * 0.32)),
            point(px(ox + mx), px(oy + my + (edge.y1 - my) * 0.16)),
        );
        pb.cubic_bezier_to(
            point(px(ox + edge.x2), px(oy + edge.y2)),
            point(px(ox + mx), px(oy + my + (edge.y2 - my) * 0.16)),
            point(px(ox + edge.x2), px(oy + my + (edge.y2 - my) * 0.32)),
        );
    } else {
        let dx = (edge.x2 - edge.x1) * 0.48;
        pb.cubic_bezier_to(
            point(px(ox + edge.x2), px(oy + edge.y2)),
            point(px(ox + edge.x1 + dx), px(oy + edge.y1)),
            point(px(ox + edge.x2 - dx), px(oy + edge.y2)),
        );
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

impl Workbench {
    pub(crate) fn render_topology_card(
        &self,
        _s: &IncomingSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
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
            Some(expand_btn.into_any_element()),
            Some(t.setting("remote.topology.description")),
        );
        let graph = self.render_topology_graph(&topology, true, 1.0, false, None, rows.narrow, cx);
        let foot = row()
            .w_full()
            .min_w_0()
            .px(px(14.))
            .py(px(8.))
            .gap(px(10.))
            .justify_between()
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
        let body = card(t, false).child(graph).child(foot);
        col()
            .child(rows.apply(
                head.id("remote-topology"),
                "remote-topology",
                t,
                true,
                t.setting("remote.topology.group"),
            ))
            .child(body)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_topology_graph(
        &self,
        topology: &Topology,
        compact: bool,
        zoom: f32,
        show_standby: bool,
        selected: Option<&str>,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = if compact { 1.0 } else { zoom };
        let stage_w: f32 = if compact {
            if narrow { 460. } else { 608. }
        } else if narrow {
            540. * scale
        } else {
            760. * scale
        };

        let linked_ends: HashSet<&str> = topology
            .links
            .iter()
            .flat_map(|l| [l.from.as_str(), l.to.as_str()])
            .collect();

        let center_id = topology.center.as_deref().or_else(|| topology.self_id());
        let center_end = center_id.and_then(|id| topology.end(id));

        let mut left_all: Vec<&TopoEnd> = topology
            .ends
            .iter()
            .filter(|e| e.kind == EndKind::Device)
            .collect();
        left_all.sort_by(|a, b| {
            let a_live = linked_ends.contains(a.id.as_str()) || a.online;
            let b_live = linked_ends.contains(b.id.as_str()) || b.online;
            b_live.cmp(&a_live).then_with(|| a.name.cmp(&b.name))
        });

        let mut right_all: Vec<&TopoEnd> = topology
            .ends
            .iter()
            .filter(|e| e.kind == EndKind::Computer && Some(e.id.as_str()) != center_id)
            .collect();
        right_all.sort_by(|a, b| {
            let a_rank = if linked_ends.contains(a.id.as_str()) {
                0
            } else if a.account.is_none() {
                1
            } else {
                2
            };
            let b_rank = if linked_ends.contains(b.id.as_str()) {
                0
            } else if b.account.is_none() {
                1
            } else {
                2
            };
            a_rank.cmp(&b_rank).then_with(|| a.name.cmp(&b.name))
        });

        let left_limit = if compact {
            4
        } else if self.live_hosts.topology.unfolded_left {
            left_all.len()
        } else {
            6
        };
        let right_limit = if compact {
            4
        } else if self.live_hosts.topology.unfolded_right {
            right_all.len()
        } else {
            6
        };

        let left_visible: Vec<&TopoEnd> = if compact {
            left_all
                .iter()
                .copied()
                .filter(|e| e.online || linked_ends.contains(e.id.as_str()))
                .take(left_limit)
                .collect()
        } else {
            left_all.iter().copied().take(left_limit).collect()
        };
        let left_more = left_all.len().saturating_sub(left_visible.len());
        let left_more_offline = compact
            && left_all
                .iter()
                .filter(|e| !e.online && !linked_ends.contains(e.id.as_str()))
                .count()
                == left_more;

        let right_visible: Vec<&TopoEnd> = right_all.iter().copied().take(right_limit).collect();
        let right_more = right_all.len().saturating_sub(right_visible.len());

        let pools: Vec<PoolNode> = pool_nodes(topology, show_standby && !compact);
        let used_relays_count: usize = pools.iter().map(|p| p.relays.len()).sum();
        let hidden_relays = topology.relays.len().saturating_sub(used_relays_count);

        // Compute deterministic coordinates so canvas edges align exactly with node cards.
        let pad_x = if compact { 14. } else { 24. * scale };
        let band_y = if compact { 12. } else { 18. * scale };
        let band_h = if compact { 52. } else { 64. * scale };
        let band_w = (stage_w - pad_x * 2.).max(240.);
        let col_gap = if compact { 32. } else { 54. * scale };
        let col_w = ((band_w - col_gap * 2.) / 3.).clamp(124., 224. * scale);
        let left_x = pad_x;
        let center_x = pad_x + col_w + col_gap;
        let right_x = pad_x + (col_w + col_gap) * 2.;

        let node_h = if compact { 44. } else { 52. * scale };
        let node_gap = if compact { 8. } else { 10. * scale };
        let zone_top = band_y + band_h + if compact { 20. } else { 32. * scale };
        let nodes_top = zone_top + 20.;

        let left_rows = left_visible.len().max(1) + usize::from(left_more > 0);
        let right_rows = right_visible.len().max(1) + usize::from(right_more > 0);
        let max_rows = left_rows.max(right_rows).max(2);
        let body_h = (max_rows as f32) * (node_h + node_gap) + 16.;
        let stage_h = (nodes_top + body_h).max(if compact { 220. } else { 380. * scale });

        // Pool anchor positions inside the Cloud band.
        let mut pool_anchors: HashMap<RelayPool, (f32, f32)> = HashMap::new();
        let pool_w = if compact { 128. } else { 156. * scale };
        let pool_h = if compact { 34. } else { 40. * scale };
        let pool_gap = 10.;
        let total_pools_w = if pools.is_empty() {
            0.
        } else {
            (pools.len() as f32) * pool_w + ((pools.len() - 1) as f32) * pool_gap
        };
        let pools_start_x = pad_x + ((band_w - total_pools_w) * 0.5).max(8.);
        let pool_y = band_y + (band_h - pool_h) * 0.5;
        let mut pool_positions: Vec<(&PoolNode, f32, f32)> = Vec::new();
        for (idx, pool_node) in pools.iter().enumerate() {
            let px_x = pools_start_x + (idx as f32) * (pool_w + pool_gap);
            pool_anchors.insert(pool_node.pool, (px_x + pool_w * 0.5, pool_y + pool_h));
            pool_positions.push((pool_node, px_x, pool_y));
        }

        // End card anchors.
        let mut end_anchors: HashMap<String, NodeAnchor> = HashMap::new();
        let center_y = nodes_top + ((max_rows as f32) * (node_h + node_gap) - node_h) * 0.42;
        if let Some(c) = center_end {
            end_anchors.insert(
                c.id.clone(),
                NodeAnchor {
                    left: center_x,
                    right: center_x + col_w,
                    mid_y: center_y + node_h * 0.5,
                    top_x: center_x + col_w * 0.5,
                    top_y: center_y,
                },
            );
        }
        for (idx, end) in left_visible.iter().enumerate() {
            let y = nodes_top + (idx as f32) * (node_h + node_gap);
            end_anchors.insert(
                end.id.clone(),
                NodeAnchor {
                    left: left_x,
                    right: left_x + col_w,
                    mid_y: y + node_h * 0.5,
                    top_x: left_x + col_w * 0.5,
                    top_y: y,
                },
            );
        }
        for (idx, end) in right_visible.iter().enumerate() {
            let y = nodes_top + (idx as f32) * (node_h + node_gap);
            end_anchors.insert(
                end.id.clone(),
                NodeAnchor {
                    left: right_x,
                    right: right_x + col_w,
                    mid_y: y + node_h * 0.5,
                    top_x: right_x + col_w * 0.5,
                    top_y: y,
                },
            );
        }

        // Compute painted edges for links (and optional standby paths).
        let selected_pool = selected.and_then(RelayPool::from_node_id);
        let selected_relay_pool = selected.and_then(|id| topology.relay(id)).map(|r| r.pool);
        let active_selected = selected.filter(|id| Some(*id) != center_id);
        let mut painted_edges: Vec<PaintedEdge> = Vec::new();
        for link in &topology.links {
            let (Some(&from_box), Some(&to_box)) =
                (end_anchors.get(&link.from), end_anchors.get(&link.to))
            else {
                continue;
            };
            let relay_pool = link
                .relay_id
                .as_deref()
                .and_then(|id| topology.relay(id))
                .map(|r| r.pool)
                .or_else(|| super::model::relay_pool_of_via(&link.via));
            let relay_down = link
                .relay_id
                .as_deref()
                .and_then(|id| topology.relay(id))
                .is_some_and(|r| r.state == RelayState::Down);
            let is_hot = active_selected.is_some_and(|sel| {
                sel == link.from
                    || sel == link.to
                    || link.relay_id.as_deref() == Some(sel)
                    || (relay_pool.is_some()
                        && (selected_pool == relay_pool || selected_relay_pool == relay_pool))
            });
            let dimmed = active_selected.is_some() && !is_hot;
            let color = if relay_down {
                t.c("topo-fail")
            } else {
                t.c(link.path.token())
            };

            if let Some(pool) = relay_pool
                && let Some(&(mx, my)) = pool_anchors.get(&pool)
            {
                painted_edges.push(PaintedEdge {
                    x1: from_box.top_x,
                    y1: from_box.top_y,
                    mid_x: Some(mx),
                    mid_y: Some(my),
                    x2: to_box.top_x,
                    y2: to_box.top_y,
                    color,
                    dashed: false,
                    hot: is_hot,
                    dimmed,
                });
            } else {
                let (x1, x2) = if from_box.top_x < to_box.top_x {
                    (from_box.right, to_box.left)
                } else {
                    (from_box.left, to_box.right)
                };
                painted_edges.push(PaintedEdge {
                    x1,
                    y1: from_box.mid_y,
                    mid_x: None,
                    mid_y: None,
                    x2,
                    y2: to_box.mid_y,
                    color,
                    dashed: false,
                    hot: is_hot,
                    dimmed,
                });
            }

            if show_standby
                && !compact
                && let Some(st) = &link.standby
            {
                let st_pool = st
                    .relay_id
                    .as_deref()
                    .and_then(|id| topology.relay(id))
                    .map(|r| r.pool)
                    .or_else(|| super::model::relay_pool_of_via(&st.via));
                let st_color = t.c(st.path.token()).opacity(0.65);
                if let Some(pool) = st_pool
                    && let Some(&(mx, my)) = pool_anchors.get(&pool)
                {
                    painted_edges.push(PaintedEdge {
                        x1: from_box.top_x,
                        y1: from_box.top_y,
                        mid_x: Some(mx),
                        mid_y: Some(my),
                        x2: to_box.top_x,
                        y2: to_box.top_y,
                        color: st_color,
                        dashed: true,
                        hot: is_hot,
                        dimmed,
                    });
                } else {
                    let (x1, x2) = if from_box.top_x < to_box.top_x {
                        (from_box.right, to_box.left)
                    } else {
                        (from_box.left, to_box.right)
                    };
                    painted_edges.push(PaintedEdge {
                        x1,
                        y1: from_box.mid_y + 5.,
                        mid_x: None,
                        mid_y: None,
                        x2,
                        y2: to_box.mid_y + 5.,
                        color: st_color,
                        dashed: true,
                        hot: is_hot,
                        dimmed,
                    });
                }
            }
        }

        let edges_layer = canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let ox = bounds.origin.x.as_f32();
                let oy = bounds.origin.y.as_f32();
                for edge in &painted_edges {
                    paint_edge(window, ox, oy, edge);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(stage_w))
        .h(px(stage_h));

        let mut stage = div()
            .relative()
            .w(px(stage_w))
            .h(px(stage_h))
            .bg(t.c("topo-canvas"))
            .overflow_hidden()
            .child(edges_layer);

        // Cloud relay band container.
        let mut cloud_band = div()
            .absolute()
            .left(px(pad_x))
            .top(px(band_y))
            .w(px(band_w))
            .h(px(band_h))
            .rounded(px(12.))
            .bg(t.c("topo-cloud"))
            .border_1()
            .border_dashed()
            .border_color(t.c("topo-cloud-line"))
            .px(px(12.))
            .flex()
            .items_center()
            .justify_between();
        if !compact {
            cloud_band = cloud_band.child(
                row()
                    .gap(px(5.))
                    .text_size(px(t.ui - 2.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child(icon("CloudIcon", 13., t.c("shell-muted")))
                    .child(t.setting("remote.topology.cloud")),
            );
        }
        if pools.is_empty() {
            cloud_band = cloud_band.child(
                div()
                    .flex_1()
                    .text_center()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(band_empty_text(t, topology)),
            );
        }
        if hidden_relays > 0 {
            let chip_label = more_relays_text(t, hidden_relays, pools.is_empty());
            let chip = button(
                t,
                if compact {
                    "topo-card-more-relays"
                } else {
                    "topo-full-more-relays"
                },
                &chip_label,
            )
            .h(px(24.))
            .px(px(8.))
            .rounded(px(999.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .text_size(px(t.ui - 2.))
            .text_color(t.c("shell-muted"))
            .hover(|d| d.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                if compact {
                    app.open_topology_overlay(None, true, window, cx);
                } else {
                    app.live_hosts.topology.details = true;
                    app.live_hosts.topology.selected = None;
                    cx.notify();
                }
            }))
            .child(SharedString::from(chip_label));
            cloud_band = cloud_band.child(chip);
        }
        stage = stage.child(cloud_band);

        // Pool nodes inside the Cloud band.
        for (idx, (pool_node, px_x, px_y)) in pool_positions.into_iter().enumerate() {
            let pool_id = pool_node.id.to_owned();
            let is_selected = selected == Some(pool_node.id);
            let down = pool_node.relays.iter().any(|r| r.state == RelayState::Down);
            let accent = if down {
                t.c("topo-fail")
            } else {
                t.c(pool_node.pool.path_kind().token())
            };
            let title = pool_node.pool.title(t);
            let sub = pool_relays_text(t, &pool_node.relays);
            let node_btn = button(
                t,
                (
                    if compact {
                        "topo-card-pool"
                    } else {
                        "topo-full-pool"
                    },
                    idx,
                ),
                title,
            )
            .absolute()
            .left(px(px_x))
            .top(px(px_y))
            .w(px(pool_w))
            .h(px(pool_h))
            .px(px(8.))
            .gap(px(7.))
            .rounded(px(9.))
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(if is_selected {
                accent
            } else {
                t.c("border-default")
            })
            .when(pool_node.idle, |d| d.border_dashed())
            .hover(|d| d.border_color(accent))
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                if compact {
                    app.open_topology_overlay(Some(pool_id.clone()), true, window, cx);
                } else {
                    app.live_hosts.topology.select(Some(pool_id.clone()), None);
                    cx.notify();
                }
            }))
            .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(accent))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 2.5))
                            .text_color(if down {
                                t.c("topo-fail")
                            } else {
                                t.c("shell-muted")
                            })
                            .child(SharedString::from(sub)),
                    ),
            );
            stage = stage.child(node_btn);
        }

        // Zone headings.
        let left_zone_label = if topology.center.is_none() {
            t.setting("remote.topology.zoneDevices")
        } else {
            t.setting("remote.topology.zoneIn")
        };
        stage = stage.child(
            div()
                .absolute()
                .left(px(left_x))
                .top(px(zone_top))
                .w(px(col_w))
                .truncate()
                .text_size(px(t.ui - 2.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-muted"))
                .child(left_zone_label),
        );
        if !right_visible.is_empty() {
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(right_x))
                    .top(px(zone_top))
                    .w(px(col_w))
                    .truncate()
                    .text_size(px(t.ui - 2.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("remote.topology.zoneOut")),
            );
        }

        // Left column: devices or empty message.
        if left_visible.is_empty() {
            let empty_msg = if !topology.remote_on {
                t.setting("remote.topology.remoteOff")
            } else {
                t.setting("remote.topology.empty")
            };
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(left_x))
                    .top(px(nodes_top))
                    .w(px(col_w))
                    .text_size(px(t.ui - 1.5))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(empty_msg),
            );
        } else {
            for (idx, end) in left_visible.iter().enumerate() {
                let y = nodes_top + (idx as f32) * (node_h + node_gap);
                stage = stage.child(self.render_end_node(
                    topology,
                    end,
                    left_x,
                    y,
                    col_w,
                    node_h,
                    compact,
                    selected == Some(end.id.as_str()),
                    ("topo-left", idx),
                    cx,
                ));
            }
        }
        if left_more > 0 {
            let more_y = nodes_top + (left_visible.len().max(1) as f32) * (node_h + node_gap);
            let key = match (left_more_offline, !t.zh && left_more == 1) {
                (true, true) => "remote.topology.offlineCount_one",
                (true, false) => "remote.topology.offlineCount_other",
                (false, true) => "remote.topology.more_one",
                (false, false) => "remote.topology.more_other",
            };
            let label = t.setting(key).replace("{{count}}", &left_more.to_string());
            stage = stage.child(
                button(
                    t,
                    if compact {
                        "topo-card-left-more"
                    } else {
                        "topo-full-left-more"
                    },
                    &label,
                )
                .absolute()
                .left(px(left_x))
                .top(px(more_y))
                .h(px(26.))
                .px(px(10.))
                .rounded(px(999.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-muted"))
                .hover(|d| d.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    if compact {
                        app.open_topology_overlay(None, false, window, cx);
                    } else {
                        app.live_hosts.topology.unfolded_left =
                            !app.live_hosts.topology.unfolded_left;
                        cx.notify();
                    }
                }))
                .child(SharedString::from(label)),
            );
        }

        // Center node: This computer.
        if let Some(center) = center_end {
            let subtitle = if topology.remote_on {
                t.setting("remote.topology.tip.hostOn")
            } else {
                t.setting("remote.topology.tip.hostOff")
            };
            let is_center_selected =
                topology.center.is_none() && selected == Some(center.id.as_str());
            let center_node_id = center.id.clone();
            let mut center_card = row()
                .id(if compact {
                    "topo-card-center"
                } else {
                    "topo-full-center"
                })
                .absolute()
                .left(px(center_x))
                .top(px(center_y))
                .w(px(col_w))
                .h(px(node_h))
                .px(px(10.))
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.c("shell-card"))
                .border_2()
                .border_color(if is_center_selected {
                    t.c("control-on")
                } else {
                    t.c("topo-ring")
                })
                .child(
                    row()
                        .size(px(26.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(7.))
                        .bg(t.c("bg-subtle"))
                        .child(icon(end_icon_name(center), 15., t.c("shell-strong"))),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(center.name.clone())),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("shell-muted"))
                                .child(subtitle),
                        ),
                );
            if topology.center.is_none() && !compact {
                center_card =
                    center_card
                        .cursor_pointer()
                        .on_click(cx.listener(move |app, _, _, cx| {
                            cx.stop_propagation();
                            app.live_hosts
                                .topology
                                .select(Some(center_node_id.clone()), None);
                            cx.notify();
                        }));
            }
            stage = stage.child(center_card);
        }

        // Right column: outbound & account computers.
        for (idx, end) in right_visible.iter().enumerate() {
            let y = nodes_top + (idx as f32) * (node_h + node_gap);
            stage = stage.child(self.render_end_node(
                topology,
                end,
                right_x,
                y,
                col_w,
                node_h,
                compact,
                selected == Some(end.id.as_str()),
                ("topo-right", idx),
                cx,
            ));
        }
        if right_more > 0 {
            let more_y = nodes_top + (right_visible.len() as f32) * (node_h + node_gap);
            let key = if !t.zh && right_more == 1 {
                "remote.topology.more_one"
            } else {
                "remote.topology.more_other"
            };
            let label = t.setting(key).replace("{{count}}", &right_more.to_string());
            stage = stage.child(
                button(
                    t,
                    if compact {
                        "topo-card-right-more"
                    } else {
                        "topo-full-right-more"
                    },
                    &label,
                )
                .absolute()
                .left(px(right_x))
                .top(px(more_y))
                .h(px(26.))
                .px(px(10.))
                .rounded(px(999.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-muted"))
                .hover(|d| d.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    if compact {
                        app.open_topology_overlay(None, false, window, cx);
                    } else {
                        app.live_hosts.topology.unfolded_right =
                            !app.live_hosts.topology.unfolded_right;
                        cx.notify();
                    }
                }))
                .child(SharedString::from(label)),
            );
        }

        stage
    }

    #[allow(clippy::too_many_arguments)]
    fn render_end_node(
        &self,
        topology: &Topology,
        end: &TopoEnd,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        compact: bool,
        is_selected: bool,
        id_prefix: (&'static str, usize),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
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
        } else {
            t.setting("remote.topology.offline").to_owned()
        };
        let accent = link
            .map(|l| t.c(l.path.token()))
            .unwrap_or_else(|| t.c("control-on"));
        let dot_color = if end.account == Some(AccountState::RemoteOff) {
            t.c("settings-warn-ink")
        } else if end.online {
            t.c("topo-direct")
        } else {
            t.c("border-strong")
        };
        let node_id = end.id.clone();
        let center_id = topology.center.clone();
        button(t, id_prefix, &end.name)
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .px(px(9.))
            .gap(px(8.))
            .rounded(px(10.))
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(if is_selected {
                accent
            } else {
                t.c("border-default")
            })
            .when(end.account.is_some(), |d| d.border_dashed())
            .hover(|d| d.border_color(accent))
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                if compact {
                    app.open_topology_overlay(Some(node_id.clone()), true, window, cx);
                } else {
                    app.live_hosts
                        .topology
                        .select(Some(node_id.clone()), center_id.as_deref());
                    cx.notify();
                }
            }))
            .child(
                div()
                    .relative()
                    .size(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(t.c("bg-subtle"))
                    .child(icon(end_icon_name(end), 14., t.c("shell-ink")))
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(7.))
                            .rounded_full()
                            .bg(dot_color)
                            .border_1()
                            .border_color(t.c("shell-card")),
                    ),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(end.name.clone())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(sub)),
                    ),
            )
    }
}
