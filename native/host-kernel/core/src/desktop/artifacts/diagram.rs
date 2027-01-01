//! Pure-Rust diagram layout, SVG rendering, cover generation, and embedded reference helpers.
//!
//! Mirrors `src/shared/diagram/{measure,ports,drawing,palette,svg}.ts`,
//! `src/shared/diagram-embed.ts`, and `native/desktop/preview/live-artifact-diagram.ts`
//! with strictly escaped SVG output and zero scripts, stylesheets, or external links.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::db;
use super::state::{ProfileContext, read_content_bytes};
use super::types::{DIAGRAM_ENTRY, MAX_STRUCTURED_BYTES, is_artifact_id, is_diagram_id};
use super::validate::parse_diagram_validate;

const FONT_SIZE: f64 = 13.0;
const LINE_HEIGHT: f64 = 18.0;
const LABEL_SIZE: f64 = 12.0;
const LABEL_HEIGHT: f64 = 20.0;
const LANE_TITLE: f64 = 36.0;
const DATA_RIM: f64 = 9.0;
const MARGIN: f64 = 32.0;
const RANK_GAP: f64 = 56.0;
const NODE_GAP: f64 = 28.0;
const LANE_PADDING: f64 = 28.0;
const PART_GAP: f64 = 48.0;
const MAX_LABEL: f64 = 180.0;
pub(crate) const MAX_EMBEDDED_DIAGRAMS: usize = 40;

const FONTS: &str = "-apple-system, BlinkMacSystemFont, 'Segoe UI', system-ui, 'PingFang SC', 'Hiragino Sans', 'Microsoft YaHei', 'Noto Sans CJK SC', sans-serif";

#[derive(Clone, Copy)]
struct ColorPaint {
    fill: &'static str,
    line: &'static str,
}

#[derive(Clone, Copy)]
struct Palette {
    ground: &'static str,
    text: &'static str,
    muted: &'static str,
    fill: &'static str,
    line: &'static str,
    edge: &'static str,
    lane: &'static str,
    lane_line: &'static str,
    gray: ColorPaint,
    blue: ColorPaint,
    green: ColorPaint,
    amber: ColorPaint,
    red: ColorPaint,
    violet: ColorPaint,
}

impl Palette {
    fn color(&self, name: &str) -> Option<ColorPaint> {
        match name {
            "gray" => Some(self.gray),
            "blue" => Some(self.blue),
            "green" => Some(self.green),
            "amber" => Some(self.amber),
            "red" => Some(self.red),
            "violet" => Some(self.violet),
            _ => None,
        }
    }
}

const LIGHT_PALETTE: Palette = Palette {
    ground: "#ffffff",
    text: "#383838",
    muted: "#5c5c5c",
    fill: "#ffffff",
    line: "#b9bbc0",
    edge: "#85888f",
    lane: "#fafafa",
    lane_line: "#e0e1e4",
    gray: ColorPaint {
        fill: "#f1f2f4",
        line: "#a4a8b0",
    },
    blue: ColorPaint {
        fill: "#e8effb",
        line: "#7fa5e6",
    },
    green: ColorPaint {
        fill: "#e6f2eb",
        line: "#74b494",
    },
    amber: ColorPaint {
        fill: "#faf1dd",
        line: "#d3a94c",
    },
    red: ColorPaint {
        fill: "#f9e9e6",
        line: "#d98c80",
    },
    violet: ColorPaint {
        fill: "#f0ebfa",
        line: "#a78fdd",
    },
};

const DARK_PALETTE: Palette = Palette {
    ground: "#141416",
    text: "#d0d0d0",
    muted: "#ababad",
    fill: "#212124",
    line: "#56575c",
    edge: "#85868c",
    lane: "#19191b",
    lane_line: "#343539",
    gray: ColorPaint {
        fill: "#2b2c30",
        line: "#6c6f77",
    },
    blue: ColorPaint {
        fill: "#1d2a40",
        line: "#4f78bd",
    },
    green: ColorPaint {
        fill: "#1b3126",
        line: "#458a67",
    },
    amber: ColorPaint {
        fill: "#352b17",
        line: "#957431",
    },
    red: ColorPaint {
        fill: "#3a2320",
        line: "#a85d52",
    },
    violet: ColorPaint {
        fill: "#2b2440",
        line: "#7a62b5",
    },
};

#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[derive(Clone)]
struct NodeItem {
    id: String,
    shape: String,
    text: String,
    color: Option<String>,
    lane: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    w: Option<f64>,
    h: Option<f64>,
}

#[derive(Clone)]
struct PlacedNode {
    id: String,
    shape: String,
    text: String,
    color: Option<String>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl PlacedNode {
    fn rect(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }
}

#[derive(Clone)]
struct EdgeItem {
    from: String,
    to: String,
    text: Option<String>,
    arrow: String,
    dashed: bool,
    color: Option<String>,
    route: String,
}

pub(crate) struct RenderedSvg {
    pub(crate) svg: String,
    pub(crate) width: i64,
    pub(crate) height: i64,
}

fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn fmt_num(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    let s = format!("{normalized:.2}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn fmt_pt(x: f64, y: f64) -> String {
    format!("{} {}", fmt_num(x), fmt_num(y))
}

fn is_wide_char(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x1100..=0x115f
            | 0x2e80..=0x303e
            | 0x3041..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1faff
    )
}

fn char_width(ch: char) -> f64 {
    if ch <= '~' {
        if matches!(
            ch,
            'i' | 'j' | 'l' | '.' | ',' | ':' | ';' | '\'' | '!' | '|'
        ) {
            return 0.29;
        }
        if matches!(
            ch,
            ' ' | 'f'
                | 'r'
                | 't'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '/'
                | '\\'
                | 'I'
                | '"'
                | '`'
                | '-'
        ) {
            return 0.38;
        }
        if matches!(ch, 'm' | 'w' | 'M' | 'W' | '@' | '%') {
            return 0.9;
        }
        if ch.is_ascii_uppercase() || matches!(ch, '&' | '#' | '+' | '=' | '<' | '>' | '~') {
            return 0.69;
        }
        return 0.58;
    }
    if matches!(ch as u32, 0x0300..=0x036f | 0x200d | 0xfe0f) {
        return 0.0;
    }
    if is_wide_char(ch) { 1.02 } else { 0.62 }
}

fn text_width(text: &str, size: f64) -> f64 {
    text.chars().map(char_width).sum::<f64>() * size
}

fn clip_text(text: &str, width: f64, size: f64) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text_width(&flat, size) <= width {
        return flat;
    }
    let mut out = String::new();
    let mut used = text_width("...", size);
    for ch in flat.chars() {
        used += char_width(ch) * size;
        if used > width {
            break;
        }
        out.push(ch);
    }
    format!("{}\u{2026}", out.trim_end())
}

fn wrap_text(text: &str, width: f64, size: f64) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut used = 0.0;
        let mut word = String::new();
        let mut word_w = 0.0;
        let flush_word = |line: &mut String,
                          used: &mut f64,
                          word: &mut String,
                          word_w: &mut f64,
                          lines: &mut Vec<String>| {
            if word.is_empty() {
                return;
            }
            let space_w = if line.is_empty() {
                0.0
            } else {
                char_width(' ') * size
            };
            if *used + space_w + *word_w <= width {
                if !line.is_empty() {
                    line.push(' ');
                    *used += space_w;
                }
                line.push_str(word);
                *used += *word_w;
            } else {
                if !line.is_empty() {
                    lines.push(line.trim_end().to_owned());
                    line.clear();
                    *used = 0.0;
                }
                if *word_w <= width {
                    line.push_str(word);
                    *used = *word_w;
                } else {
                    for ch in word.chars() {
                        let cw = char_width(ch) * size;
                        if !line.is_empty() && *used + cw > width {
                            lines.push(line.trim_end().to_owned());
                            line.clear();
                            *used = 0.0;
                        }
                        line.push(ch);
                        *used += cw;
                    }
                }
            }
            word.clear();
            *word_w = 0.0;
        };

        for ch in para.chars() {
            if ch == ' ' {
                flush_word(&mut line, &mut used, &mut word, &mut word_w, &mut lines);
            } else if is_wide_char(ch) {
                flush_word(&mut line, &mut used, &mut word, &mut word_w, &mut lines);
                let cw = char_width(ch) * size;
                if !line.is_empty() && used + cw > width {
                    lines.push(line.trim_end().to_owned());
                    line.clear();
                    used = 0.0;
                }
                line.push(ch);
                used += cw;
            } else {
                word.push(ch);
                word_w += char_width(ch) * size;
            }
        }
        flush_word(&mut line, &mut used, &mut word, &mut word_w, &mut lines);
        lines.push(line.trim_end().to_owned());
    }
    lines
}

fn shape_room(shape: &str) -> (f64, f64, f64) {
    match shape {
        "decision" => (148.0, 84.0, 260.0),
        "start-end" => (124.0, 44.0, 220.0),
        "data" => (132.0, 68.0, 220.0),
        "text" => (48.0, 26.0, 260.0),
        "note" => (168.0, 60.0, 240.0),
        "lane" => (480.0, 140.0, 480.0),
        _ => (148.0, 52.0, 220.0),
    }
}

fn text_room(shape: &str, w: f64, h: f64) -> (f64, f64) {
    match shape {
        "decision" => (w * 0.6, h * 0.52),
        "data" => (w - 24.0, h - 28.0),
        "start-end" => (w - 32.0, h - 8.0),
        "text" => (w, h),
        _ => (w - 24.0, h - 14.0),
    }
}

fn node_size(node: &NodeItem) -> (f64, f64) {
    let (min_w, min_h, max_w) = shape_room(&node.shape);
    if node.shape == "lane" {
        return (node.w.unwrap_or(min_w), node.h.unwrap_or(min_h));
    }
    let height_at = |w: f64| -> f64 {
        let (inner_w, inner_h) = text_room(&node.shape, w, 1000.0);
        let lines = wrap_text(&node.text, inner_w.max(FONT_SIZE), FONT_SIZE).len() as f64;
        let words = lines * LINE_HEIGHT;
        let h = if node.shape == "decision" {
            words / 0.52
        } else {
            words + (1000.0 - inner_h)
        };
        min_h.max((h / 2.0).ceil() * 2.0)
    };
    let mut w = node.w.unwrap_or(min_w);
    if node.w.is_none() {
        if node.shape == "text" {
            let longest = node
                .text
                .split('\n')
                .map(|l| text_width(l, FONT_SIZE))
                .fold(0.0_f64, f64::max);
            w = max_w.min(min_w.max((longest / 2.0).ceil() * 2.0 + 4.0));
        } else {
            while w < max_w && height_at(w) > min_h {
                w = (w + 12.0).min(max_w);
            }
        }
    }
    let h = node.h.unwrap_or_else(|| height_at(w));
    (w, h)
}

fn node_lines(node: &PlacedNode) -> Vec<String> {
    let (room_w, room_h) = text_room(&node.shape, node.w, node.h);
    let width = room_w.max(FONT_SIZE);
    let lines = wrap_text(&node.text, width, FONT_SIZE);
    let most = ((room_h + 2.0) / LINE_HEIGHT).floor().max(1.0) as usize;
    if lines.len() <= most {
        return lines;
    }
    let mut kept = lines[..most].to_vec();
    let merged = format!("{} {}\u{2026}", kept[most - 1], lines[most]);
    kept[most - 1] = clip_text(&merged, width, FONT_SIZE);
    kept
}

fn round_rect(r: Rect, radius: f64) -> String {
    let rad = radius.min(r.w / 2.0).min(r.h / 2.0);
    let arc = |px: f64, py: f64| {
        format!(
            "A{} {} 0 0 1 {}",
            fmt_num(rad),
            fmt_num(rad),
            fmt_pt(px, py)
        )
    };
    format!(
        "M{}H{}{}V{}{}H{}{}V{}{}Z",
        fmt_pt(r.x + rad, r.y),
        fmt_num(r.x + r.w - rad),
        arc(r.x + r.w, r.y + rad),
        fmt_num(r.y + r.h - rad),
        arc(r.x + r.w - rad, r.y + r.h),
        fmt_num(r.x + rad),
        arc(r.x, r.y + r.h - rad),
        fmt_num(r.y + rad),
        arc(r.x + rad, r.y),
    )
}

fn node_outline(node: &PlacedNode) -> (String, String) {
    let Rect { x, y, w, h } = node.rect();
    match node.shape.as_str() {
        "text" => (String::new(), String::new()),
        "start-end" => (round_rect(node.rect(), h / 2.0), String::new()),
        "decision" => (
            format!(
                "M{}L{}L{}L{}Z",
                fmt_pt(x + w / 2.0, y),
                fmt_pt(x + w, y + h / 2.0),
                fmt_pt(x + w / 2.0, y + h),
                fmt_pt(x, y + h / 2.0),
            ),
            String::new(),
        ),
        "data" => {
            let rim = DATA_RIM.min(h / 4.0);
            let arc = |px: f64, py: f64, sweep: u8| {
                format!(
                    "A{} {} 0 0 {sweep} {}",
                    fmt_num(w / 2.0),
                    fmt_num(rim),
                    fmt_pt(px, py)
                )
            };
            let outline = format!(
                "M{}{}V{}{}Z",
                fmt_pt(x, y + rim),
                arc(x + w, y + rim, 1),
                fmt_num(y + h - rim),
                arc(x, y + h - rim, 1),
            );
            let detail = format!("M{}{}", fmt_pt(x, y + rim), arc(x + w, y + rim, 0));
            (outline, detail)
        }
        "note" => {
            let fold = 14.0_f64.min(w / 3.0).min(h / 3.0);
            let outline = format!(
                "M{}H{}L{}V{}H{}Z",
                fmt_pt(x, y),
                fmt_num(x + w - fold),
                fmt_pt(x + w, y + fold),
                fmt_num(y + h),
                fmt_num(x),
            );
            let detail = format!(
                "M{}V{}H{}",
                fmt_pt(x + w - fold, y),
                fmt_num(y + fold),
                fmt_num(x + w),
            );
            (outline, detail)
        }
        _ => (round_rect(node.rect(), 8.0), String::new()),
    }
}

fn place_nodes(raw_nodes: &[NodeItem], edges: &[EdgeItem], direction: &str) -> Vec<PlacedNode> {
    let mut non_lanes: Vec<&NodeItem> = Vec::new();
    let mut lanes: Vec<&NodeItem> = Vec::new();
    for n in raw_nodes {
        if n.shape == "lane" {
            lanes.push(n);
        } else {
            non_lanes.push(n);
        }
    }

    let mut sizes: HashMap<&str, (f64, f64)> = HashMap::new();
    for n in raw_nodes {
        sizes.insert(n.id.as_str(), node_size(n));
    }

    // Topological ranking for unplaced non-lane nodes (breaking cycles via DFS back-edges).
    let non_lane_ids: Vec<&str> = non_lanes.iter().map(|n| n.id.as_str()).collect();
    let id_set: HashSet<&str> = non_lane_ids.iter().copied().collect();
    let mut adj: HashMap<&str, Vec<&str>> =
        non_lane_ids.iter().map(|&id| (id, Vec::new())).collect();
    let mut indeg: HashMap<&str, usize> = non_lane_ids.iter().map(|&id| (id, 0)).collect();
    for e in edges {
        if e.from != e.to && id_set.contains(e.from.as_str()) && id_set.contains(e.to.as_str()) {
            adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
            *indeg.entry(e.to.as_str()).or_insert(0) += 1;
        }
    }

    let mut rank: HashMap<&str, usize> = non_lane_ids.iter().map(|&id| (id, 0)).collect();
    let mut q: VecDeque<&str> = non_lane_ids
        .iter()
        .copied()
        .filter(|id| indeg.get(id).copied().unwrap_or(0) == 0)
        .collect();
    let mut visited = 0usize;
    while let Some(u) = q.pop_front() {
        visited += 1;
        let ur = rank[u];
        if let Some(nexts) = adj.get(u) {
            for &v in nexts {
                let entry = rank.entry(v).or_insert(0);
                if ur + 1 > *entry {
                    *entry = ur + 1;
                }
                if let Some(deg) = indeg.get_mut(v) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        q.push_back(v);
                    }
                }
            }
        }
    }
    if visited < non_lane_ids.len() {
        // Assign deterministic fallback ranks to cycle members.
        let mut next_r = rank.values().copied().max().unwrap_or(0);
        for &id in &non_lane_ids {
            if indeg.get(id).copied().unwrap_or(0) > 0 {
                rank.insert(id, next_r);
                next_r += 1;
            }
        }
    }

    let horizontal = matches!(direction, "right" | "left");
    let reverse = matches!(direction, "left" | "up");

    // Group unplaced nodes by lane (None = ungrouped).
    let mut lane_groups: Vec<(Option<&str>, Vec<&NodeItem>)> = Vec::new();
    for lane in &lanes {
        let members: Vec<&NodeItem> = non_lanes
            .iter()
            .copied()
            .filter(|n| n.lane.as_deref() == Some(lane.id.as_str()))
            .collect();
        lane_groups.push((Some(lane.id.as_str()), members));
    }
    let ungrouped: Vec<&NodeItem> = non_lanes
        .iter()
        .copied()
        .filter(|n| n.lane.is_none())
        .collect();
    if !ungrouped.is_empty() {
        lane_groups.push((None, ungrouped));
    }

    let mut placed_map: HashMap<String, PlacedNode> = HashMap::new();
    let mut cross_cursor = 0.0_f64;

    for (lane_opt, members) in &lane_groups {
        let mut by_rank: HashMap<usize, Vec<&NodeItem>> = HashMap::new();
        let mut max_rank = 0usize;
        for &m in members {
            let r = rank.get(m.id.as_str()).copied().unwrap_or(0);
            max_rank = max_rank.max(r);
            by_rank.entry(r).or_default().push(m);
        }

        let along_start = if lane_opt.is_some() {
            LANE_TITLE + LANE_PADDING
        } else {
            0.0
        };
        let cross_start = cross_cursor
            + if lane_opt.is_some() {
                LANE_PADDING
            } else {
                0.0
            };

        let mut along_cursor = along_start;
        let mut group_max_cross = 0.0_f64;
        let rank_order: Vec<usize> = if reverse {
            (0..=max_rank).rev().collect()
        } else {
            (0..=max_rank).collect()
        };

        for r in rank_order {
            let Some(row) = by_rank.get(&r) else {
                continue;
            };
            let mut rank_along = 0.0_f64;
            let mut local_cross = 0.0_f64;
            for &node in row {
                let (w, h) = sizes[node.id.as_str()];
                let (la, lc) = if horizontal { (w, h) } else { (h, w) };
                rank_along = rank_along.max(la);
                let (auto_x, auto_y) = if horizontal {
                    (along_cursor, cross_start + local_cross)
                } else {
                    (cross_start + local_cross, along_cursor)
                };
                let px = node.x.unwrap_or(auto_x);
                let py = node.y.unwrap_or(auto_y);
                placed_map.insert(
                    node.id.clone(),
                    PlacedNode {
                        id: node.id.clone(),
                        shape: node.shape.clone(),
                        text: node.text.clone(),
                        color: node.color.clone(),
                        x: px,
                        y: py,
                        w,
                        h,
                    },
                );
                local_cross += lc + NODE_GAP;
            }
            if local_cross > 0.0 {
                group_max_cross = group_max_cross.max(local_cross - NODE_GAP);
                along_cursor += rank_along + RANK_GAP;
            }
        }

        if let Some(lane_id) = lane_opt {
            let lane_node = lanes.iter().find(|l| l.id == *lane_id).unwrap();
            let (def_w, def_h) = sizes[*lane_id];
            let member_boxes: Vec<Rect> = members
                .iter()
                .filter_map(|m| placed_map.get(&m.id).map(PlacedNode::rect))
                .collect();
            let (lx, ly, lw, lh) = if let (Some(x), Some(y), Some(w), Some(h)) =
                (lane_node.x, lane_node.y, lane_node.w, lane_node.h)
            {
                (x, y, w, h)
            } else if !member_boxes.is_empty() {
                let min_x = member_boxes
                    .iter()
                    .map(|b| b.x)
                    .fold(f64::INFINITY, f64::min);
                let min_y = member_boxes
                    .iter()
                    .map(|b| b.y)
                    .fold(f64::INFINITY, f64::min);
                let max_x = member_boxes
                    .iter()
                    .map(|b| b.x + b.w)
                    .fold(f64::NEG_INFINITY, f64::max);
                let max_y = member_boxes
                    .iter()
                    .map(|b| b.y + b.h)
                    .fold(f64::NEG_INFINITY, f64::max);
                if horizontal {
                    let x = lane_node.x.unwrap_or(min_x - LANE_TITLE - LANE_PADDING);
                    let y = lane_node.y.unwrap_or(min_y - LANE_PADDING);
                    let w = lane_node.w.unwrap_or((max_x + LANE_PADDING - x).max(def_w));
                    let h = lane_node.h.unwrap_or((max_y + LANE_PADDING - y).max(def_h));
                    (x, y, w, h)
                } else {
                    let x = lane_node.x.unwrap_or(min_x - LANE_PADDING);
                    let y = lane_node.y.unwrap_or(min_y - LANE_TITLE - LANE_PADDING);
                    let w = lane_node.w.unwrap_or((max_x + LANE_PADDING - x).max(def_w));
                    let h = lane_node.h.unwrap_or((max_y + LANE_PADDING - y).max(def_h));
                    (x, y, w, h)
                }
            } else {
                let (ax, ay) = if horizontal {
                    (0.0, cross_cursor)
                } else {
                    (cross_cursor, 0.0)
                };
                (
                    lane_node.x.unwrap_or(ax),
                    lane_node.y.unwrap_or(ay),
                    def_w,
                    def_h,
                )
            };
            placed_map.insert(
                lane_node.id.clone(),
                PlacedNode {
                    id: lane_node.id.clone(),
                    shape: "lane".to_owned(),
                    text: lane_node.text.clone(),
                    color: lane_node.color.clone(),
                    x: lx,
                    y: ly,
                    w: lw,
                    h: lh,
                },
            );
            cross_cursor += if horizontal { lh } else { lw } + PART_GAP;
        } else if group_max_cross > 0.0 {
            cross_cursor += group_max_cross + PART_GAP;
        }
    }

    raw_nodes
        .iter()
        .filter_map(|n| placed_map.remove(&n.id))
        .collect()
}

fn port_point(node: &PlacedNode, side: &str) -> Point {
    let cx = node.x + node.w / 2.0;
    let cy = node.y + node.h / 2.0;
    match side {
        "top" => Point { x: cx, y: node.y },
        "bottom" => Point {
            x: cx,
            y: node.y + node.h,
        },
        "left" => Point { x: node.x, y: cy },
        _ => Point {
            x: node.x + node.w,
            y: cy,
        },
    }
}

fn pick_sides(from: &PlacedNode, to: &PlacedNode, direction: &str) -> (&'static str, &'static str) {
    let fx = from.x + from.w / 2.0;
    let fy = from.y + from.h / 2.0;
    let tx = to.x + to.w / 2.0;
    let ty = to.y + to.h / 2.0;
    let dx = tx - fx;
    let dy = ty - fy;
    if matches!(direction, "down" | "up") {
        if dy.abs() >= dx.abs() * 0.5 {
            if dy >= 0.0 {
                ("bottom", "top")
            } else {
                ("top", "bottom")
            }
        } else if dx >= 0.0 {
            ("right", "left")
        } else {
            ("left", "right")
        }
    } else if dx.abs() >= dy.abs() * 0.5 {
        if dx >= 0.0 {
            ("right", "left")
        } else {
            ("left", "right")
        }
    } else if dy >= 0.0 {
        ("bottom", "top")
    } else {
        ("top", "bottom")
    }
}

fn arrow_head(tip: Point, from: Point) -> String {
    let len = (tip.x - from.x).hypot(tip.y - from.y);
    let len = if len < 1e-6 { 1.0 } else { len };
    let ux = (tip.x - from.x) / len;
    let uy = (tip.y - from.y) / len;
    let bx = tip.x - ux * 9.0;
    let by = tip.y - uy * 9.0;
    format!(
        "M{}L{}L{}Z",
        fmt_pt(tip.x, tip.y),
        fmt_pt(bx - uy * 4.5, by + ux * 4.5),
        fmt_pt(bx + uy * 4.5, by - ux * 4.5),
    )
}

fn route_edge(
    from: &PlacedNode,
    to: &PlacedNode,
    edge: &EdgeItem,
    direction: &str,
) -> (Vec<Point>, String, String, Option<(Rect, String)>) {
    let (out_side, in_side) = pick_sides(from, to, direction);
    let p0 = port_point(from, out_side);
    let p1 = port_point(to, in_side);
    let points = if edge.from == edge.to {
        let loop_w = 28.0;
        let loop_h = 28.0;
        let a = port_point(from, "right");
        let b = port_point(from, "bottom");
        vec![
            a,
            Point {
                x: a.x + loop_w,
                y: a.y,
            },
            Point {
                x: a.x + loop_w,
                y: b.y + loop_h,
            },
            Point {
                x: b.x,
                y: b.y + loop_h,
            },
            b,
        ]
    } else if edge.route == "straight" || (p0.x - p1.x).abs() < 1.0 || (p0.y - p1.y).abs() < 1.0 {
        vec![p0, p1]
    } else if matches!(out_side, "left" | "right") {
        let mx = (p0.x + p1.x) / 2.0;
        vec![p0, Point { x: mx, y: p0.y }, Point { x: mx, y: p1.y }, p1]
    } else {
        let my = (p0.y + p1.y) / 2.0;
        vec![p0, Point { x: p0.x, y: my }, Point { x: p1.x, y: my }, p1]
    };

    let line = if edge.route == "curve" && points.len() >= 2 {
        let last = *points.last().unwrap();
        let mx = (p0.x + last.x) / 2.0;
        let my = (p0.y + last.y) / 2.0;
        if matches!(out_side, "left" | "right") {
            format!(
                "M{}C{} {} {}",
                fmt_pt(p0.x, p0.y),
                fmt_pt(mx, p0.y),
                fmt_pt(mx, last.y),
                fmt_pt(last.x, last.y),
            )
        } else {
            format!(
                "M{}C{} {} {}",
                fmt_pt(p0.x, p0.y),
                fmt_pt(p0.x, my),
                fmt_pt(last.x, my),
                fmt_pt(last.x, last.y),
            )
        }
    } else {
        let mut d = format!("M{}", fmt_pt(points[0].x, points[0].y));
        for pt in &points[1..] {
            let _ = write!(&mut d, "L{}", fmt_pt(pt.x, pt.y));
        }
        d
    };

    let mut heads = String::new();
    if points.len() >= 2 {
        if edge.arrow != "none" {
            heads.push_str(&arrow_head(
                points[points.len() - 1],
                points[points.len() - 2],
            ));
        }
        if edge.arrow == "both" {
            heads.push_str(&arrow_head(points[0], points[1]));
        }
    }

    let label = edge.text.as_deref().and_then(|raw| {
        let clipped = clip_text(raw, MAX_LABEL, LABEL_SIZE);
        if clipped.is_empty() {
            return None;
        }
        let mid_idx = points.len() / 2;
        let a = points[mid_idx.saturating_sub(1)];
        let b = points[mid_idx.min(points.len() - 1)];
        let cx = (a.x + b.x) / 2.0;
        let cy = (a.y + b.y) / 2.0;
        let lw = text_width(&clipped, LABEL_SIZE) + 12.0;
        let lh = LABEL_HEIGHT;
        Some((
            Rect {
                x: cx - lw / 2.0,
                y: cy - lh / 2.0,
                w: lw,
                h: lh,
            },
            clipped,
        ))
    });

    (points, line, heads, label)
}

fn render_page_svg(page: &Value, palette: Palette) -> Result<RenderedSvg, &'static str> {
    let obj = page.as_object().ok_or("request_failed")?;
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("Diagram");
    let direction = obj
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or("right");

    let raw_nodes: Vec<NodeItem> = obj
        .get("nodes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let o = v.as_object()?;
                    Some(NodeItem {
                        id: o.get("id")?.as_str()?.to_owned(),
                        shape: o
                            .get("shape")
                            .and_then(Value::as_str)
                            .unwrap_or("step")
                            .to_owned(),
                        text: o
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        color: o
                            .get("color")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        lane: o.get("lane").and_then(Value::as_str).map(ToOwned::to_owned),
                        x: o.get("x").and_then(Value::as_f64),
                        y: o.get("y").and_then(Value::as_f64),
                        w: o.get("w").and_then(Value::as_f64),
                        h: o.get("h").and_then(Value::as_f64),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let edges: Vec<EdgeItem> = obj
        .get("edges")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let o = v.as_object()?;
                    Some(EdgeItem {
                        from: o.get("from")?.as_str()?.to_owned(),
                        to: o.get("to")?.as_str()?.to_owned(),
                        text: o.get("text").and_then(Value::as_str).map(ToOwned::to_owned),
                        arrow: o
                            .get("arrow")
                            .and_then(Value::as_str)
                            .unwrap_or("end")
                            .to_owned(),
                        dashed: o.get("dashed").and_then(Value::as_bool) == Some(true),
                        color: o
                            .get("color")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        route: o
                            .get("route")
                            .and_then(Value::as_str)
                            .unwrap_or("elbow")
                            .to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let placed = place_nodes(&raw_nodes, &edges, direction);
    let by_id: HashMap<&str, &PlacedNode> = placed.iter().map(|n| (n.id.as_str(), n)).collect();

    let mut routed_edges = Vec::with_capacity(edges.len());
    for e in &edges {
        if let (Some(&from), Some(&to)) = (by_id.get(e.from.as_str()), by_id.get(e.to.as_str())) {
            let (pts, line, heads, label) = route_edge(from, to, e, direction);
            routed_edges.push((e, pts, line, heads, label));
        }
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut include_box = |r: Rect| {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
        max_x = max_x.max(r.x + r.w);
        max_y = max_y.max(r.y + r.h);
    };
    for node in &placed {
        include_box(node.rect());
    }
    for (_, pts, _, _, label) in &routed_edges {
        for p in pts {
            include_box(Rect {
                x: p.x - 5.0,
                y: p.y - 5.0,
                w: 10.0,
                h: 10.0,
            });
        }
        if let Some((lr, _)) = label {
            include_box(*lr);
        }
    }
    let bounds = if min_x.is_finite() {
        Rect {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0.0),
            h: (max_y - min_y).max(0.0),
        }
    } else {
        Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        }
    };

    let vx = (bounds.x - MARGIN).floor() as i64;
    let vy = (bounds.y - MARGIN).floor() as i64;
    let width = ((bounds.w + 2.0 * MARGIN).ceil() as i64).max(1);
    let height = ((bounds.h + 2.0 * MARGIN).ceil() as i64).max(1);

    let mut out: Vec<String> = vec![
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"{vx} {vy} {width} {height}\" font-family=\"{FONTS}\" font-size=\"{FONT_SIZE}\">"
        ),
        format!("<title>{}</title>", escape_xml(name)),
        format!(
            "<rect x=\"{vx}\" y=\"{vy}\" width=\"{width}\" height=\"{height}\" fill=\"{}\"/>",
            palette.ground
        ),
    ];

    let upright = matches!(direction, "right" | "left");
    for node in placed.iter().filter(|n| n.shape == "lane") {
        let paint = node.color.as_deref().and_then(|c| palette.color(c));
        let strip = if upright {
            Rect {
                x: if direction == "right" {
                    node.x
                } else {
                    node.x + node.w - LANE_TITLE
                },
                y: node.y,
                w: LANE_TITLE,
                h: node.h,
            }
        } else {
            Rect {
                x: node.x,
                y: if direction == "down" {
                    node.y
                } else {
                    node.y + node.h - LANE_TITLE
                },
                w: node.w,
                h: LANE_TITLE,
            }
        };
        let line_color = paint.map_or(palette.lane_line, |p| p.line);
        let fill_color = paint.map_or(palette.lane, |p| p.fill);
        out.push(format!(
            "<path d=\"{}\" fill=\"{}\" stroke=\"{line_color}\"/>",
            round_rect(node.rect(), 10.0),
            palette.lane
        ));
        out.push(format!(
            "<path d=\"{}\" fill=\"{fill_color}\" stroke=\"{line_color}\"/>",
            round_rect(strip, 10.0)
        ));
        let cx = strip.x + strip.w / 2.0;
        let cy = strip.y + strip.h / 2.0;
        let clipped = clip_text(
            &node.text,
            (if upright { node.h } else { node.w }) - 16.0,
            FONT_SIZE,
        );
        let turned = if upright {
            format!(" transform=\"rotate(-90 {} {})\"", fmt_num(cx), fmt_num(cy))
        } else {
            String::new()
        };
        out.push(format!(
            "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" font-weight=\"600\" fill=\"{}\"{turned}>{}</text>",
            fmt_num(cx),
            fmt_num(cy + FONT_SIZE * 0.35),
            palette.text,
            escape_xml(&clipped),
        ));
    }

    for (edge, _, line, heads, _) in &routed_edges {
        let color = edge
            .color
            .as_deref()
            .and_then(|c| palette.color(c))
            .map_or(palette.edge, |p| p.line);
        let dash = if edge.dashed {
            " stroke-dasharray=\"5 4\""
        } else {
            ""
        };
        out.push(format!(
            "<path d=\"{line}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"1.5\"{dash}/>"
        ));
        if !heads.is_empty() {
            out.push(format!("<path d=\"{heads}\" fill=\"{color}\"/>"));
        }
    }

    for node in placed.iter().filter(|n| n.shape != "lane") {
        let paint = node.color.as_deref().and_then(|c| palette.color(c));
        let line = paint.map_or(palette.line, |p| p.line);
        let (outline, detail) = node_outline(node);
        if !outline.is_empty() {
            let fill = paint.map_or(palette.fill, |p| p.fill);
            out.push(format!(
                "<path d=\"{outline}\" fill=\"{fill}\" stroke=\"{line}\" stroke-width=\"1.25\"/>"
            ));
        }
        if !detail.is_empty() {
            out.push(format!(
                "<path d=\"{detail}\" fill=\"none\" stroke=\"{line}\" stroke-width=\"1.25\"/>"
            ));
        }
        let start = node.shape == "note" || node.shape == "text";
        let tx = if start {
            node.x + if node.shape == "note" { 12.0 } else { 0.0 }
        } else {
            node.x + node.w / 2.0
        };
        let lines = node_lines(node);
        let middle = node.y
            + node.h / 2.0
            + if node.shape == "data" {
                DATA_RIM / 2.0
            } else {
                0.0
            };
        let first_y = middle - ((lines.len().saturating_sub(1) as f64) * LINE_HEIGHT) / 2.0
            + FONT_SIZE * 0.35;
        let anchor = if start { "start" } else { "middle" };
        let ink = if node.shape == "text" {
            paint.map_or(palette.muted, |p| p.line)
        } else {
            palette.text
        };
        for (i, row) in lines.iter().enumerate() {
            if row.is_empty() {
                continue;
            }
            out.push(format!(
                "<text x=\"{}\" y=\"{}\" text-anchor=\"{anchor}\" fill=\"{ink}\">{}</text>",
                fmt_num(tx),
                fmt_num(first_y + (i as f64) * LINE_HEIGHT),
                escape_xml(row),
            ));
        }
    }

    for (_, _, _, _, label) in &routed_edges {
        if let Some((lr, text)) = label {
            out.push(format!(
                "<path d=\"{}\" fill=\"{}\"/>",
                round_rect(*lr, 5.0),
                palette.ground
            ));
            out.push(format!(
                "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" font-size=\"{LABEL_SIZE}\" fill=\"{}\">{}</text>",
                fmt_num(lr.x + lr.w / 2.0),
                fmt_num(lr.y + lr.h / 2.0 + LABEL_SIZE * 0.35),
                palette.muted,
                escape_xml(text),
            ));
        }
    }

    out.push("</svg>".to_owned());
    out.push(String::new());
    Ok(RenderedSvg {
        svg: out.join("\n"),
        width,
        height,
    })
}

fn preview_svg(rendered: &RenderedSvg) -> String {
    let max_dim = rendered.width.max(rendered.height) as f64;
    let scale = (2048.0 / max_dim.max(1.0)).min(1.0);
    if (scale - 1.0).abs() < f64::EPSILON {
        return rendered.svg.clone();
    }
    let w = ((rendered.width as f64) * scale).round().max(1.0) as i64;
    let h = ((rendered.height as f64) * scale).round().max(1.0) as i64;
    let needle = format!(
        "width=\"{}\" height=\"{}\"",
        rendered.width, rendered.height
    );
    let repl = format!("width=\"{w}\" height=\"{h}\"");
    rendered.svg.replacen(&needle, &repl, 1)
}

pub(crate) fn diagram_preview(text: &str, max_bytes: usize, max_source_chars: usize) -> Value {
    let Ok(diagram) = parse_diagram_validate(text) else {
        return json!({ "kind": "empty", "reason": "invalid_content" });
    };
    let Some(raw_pages) = diagram.get("pages").and_then(Value::as_array) else {
        return json!({ "kind": "empty", "reason": "invalid_content" });
    };
    let mut pages = Vec::with_capacity(raw_pages.len());
    let mut size = 0usize;
    for page in raw_pages {
        let name = page
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Diagram");
        let Ok(light) = render_page_svg(page, LIGHT_PALETTE) else {
            return json!({ "kind": "empty", "reason": "invalid_content" });
        };
        let Ok(dark) = render_page_svg(page, DARK_PALETTE) else {
            return json!({ "kind": "empty", "reason": "invalid_content" });
        };
        let preview = json!({
            "name": name,
            "light": preview_svg(&light),
            "dark": preview_svg(&dark),
            "width": light.width,
            "height": light.height,
        });
        size = size.saturating_add(
            serde_json::to_string(&preview)
                .map(|s| s.len())
                .unwrap_or(0),
        );
        if size > max_bytes {
            return json!({ "kind": "tooLarge", "size": size, "maxBytes": max_bytes });
        }
        pages.push(preview);
    }
    let text_json_bytes = serde_json::to_string(text)
        .map(|s| s.len())
        .unwrap_or(usize::MAX);
    let editable = text.encode_utf16().count() <= max_source_chars
        && size.saturating_add(text_json_bytes) <= max_bytes;
    let mut out = serde_json::Map::new();
    out.insert("kind".into(), json!("diagram"));
    out.insert("pages".into(), Value::Array(pages));
    if editable {
        out.insert("rawJson".into(), json!(text));
    }
    Value::Object(out)
}

pub(crate) fn diagram_cover(text: &str, dark: bool, max_bytes: usize) -> Option<String> {
    let diagram = parse_diagram_validate(text).ok()?;
    let page = diagram.get("pages")?.as_array()?.first()?;
    let palette = if dark { DARK_PALETTE } else { LIGHT_PALETTE };
    let rendered = render_page_svg(page, palette).ok()?;
    let svg = preview_svg(&rendered);
    if svg.len() <= max_bytes {
        Some(svg)
    } else {
        None
    }
}

pub(crate) fn export_diagram_svg(
    diagram: &Value,
    page_index: usize,
) -> Result<String, &'static str> {
    let pages = diagram
        .get("pages")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let page = pages.get(page_index).ok_or("invalid_request")?;
    Ok(render_page_svg(page, LIGHT_PALETTE)?.svg)
}

pub(crate) fn node_name(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > max_chars {
        let kept: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        format!("{}\u{2026}", kept.trim_end())
    } else {
        collapsed
    }
}

/// Parses `kettu://artifact/<id>[?page=<pageId>]` or `kettu://diagram/<id>[?page=<pageId>]`.
pub(crate) fn parse_diagram_ref(target: &str) -> Option<(String, Option<String>)> {
    let trimmed = target.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("kettu://artifact/") {
        &trimmed["kettu://artifact/".len()..]
    } else if lower.starts_with("kettu://diagram/") {
        &trimmed["kettu://diagram/".len()..]
    } else {
        return None;
    };
    let (id_part, query_part) = match rest.find(['?', '#']) {
        Some(idx) => (&rest[..idx], Some(&rest[idx..])),
        None => (rest, None),
    };
    if !is_artifact_id(id_part) {
        return None;
    }
    let mut page_id = None;
    if let Some(q) = query_part {
        if let Some(qs) = q.strip_prefix('?') {
            let qs = qs.split('#').next().unwrap_or(qs);
            for pair in qs.split('&') {
                if let Some((k, v)) = pair.split_once('=')
                    && k == "page"
                    && !v.is_empty()
                {
                    if !is_diagram_id(v) {
                        return None;
                    }
                    page_id = Some(v.to_owned());
                }
            }
        }
    }
    Some((id_part.to_owned(), page_id))
}

/// Resolves an embedded diagram reference from `threads.db` enforcing same-project and active-account
/// isolation, returning `(svg, title, width, height)` for the requested page when ready.
pub(crate) fn resolve_embedded_diagram_svg(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    host_project: &str,
    ref_id: &str,
    page_id: Option<&str>,
    dark: bool,
) -> Option<String> {
    let found = db::get_found_version(
        conn,
        ref_id,
        None,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )
    .ok()?;
    if found.artifact.project != host_project || found.artifact.deleted_at.is_some() {
        return None;
    }
    if found.type_info.as_ref().map(|t| t.name.as_str()) != Some("diagram") {
        return None;
    }
    let entry = found.files.iter().find(|f| f.path == DIAGRAM_ENTRY)?;
    if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
        return None;
    }
    let bytes = read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let parsed = parse_diagram_validate(&text).ok()?;
    let pages = parsed.get("pages")?.as_array()?;
    let page = match page_id {
        Some(pid) => pages
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))?,
        None => pages.first()?,
    };
    let palette = if dark { DARK_PALETTE } else { LIGHT_PALETTE };
    let rendered = render_page_svg(page, palette).ok()?;
    Some(rendered.svg)
}
