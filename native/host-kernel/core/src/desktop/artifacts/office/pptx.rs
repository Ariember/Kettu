use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::OfficeError;
use super::archive::{ArchiveError, OfficeArchive, RelEntry, rels_path, write_zip};
use super::xml::{XmlNode, escape_xml, inspect_image};
use crate::desktop::artifacts::types::{MAX_DISK_FILE_BYTES, MAX_VERSION_BYTES, VERSION_FILES};
use crate::desktop::artifacts::validate::parse_deck_validate;

const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const P_NS: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

const EMU_PER_PT: f64 = 12_700.0;
const EMU_PER_INCH: f64 = 914_400.0;

const SLIDE_MAX_SLIDES: usize = 200;
const SLIDE_MAX_ELEMENTS: usize = 60;
const SLIDE_MAX_ELEMENT_TEXT: usize = 3_000;
const SLIDE_MAX_TABLE_ROWS: usize = 30;
const SLIDE_MAX_TABLE_COLS: usize = 12;
const SLIDE_MAX_CELL: usize = 300;
const SLIDE_MAX_NOTES: usize = 5_000;
const SLIDE_MAX_BOX_PX: f64 = 5_000.0;
const SLIDE_MIN_SIZE: f64 = 4.0;
const SLIDE_MAX_SIZE: f64 = 400.0;

const DECK_WIDTH_IN: f64 = 10.0;
const MARGIN_IN: f64 = 0.6;
const BODY_PT: f64 = 18.0;
const TITLE_TOP_IN: f64 = 0.4;
const TITLE_HEIGHT_IN: f64 = 0.9;
const BODY_TOP_IN: f64 = 1.45;
const ACCENT_PX: f64 = 8.0;
const ACCENT_GAP_PX: f64 = 20.0;
const ELEMENT_TEXT_SIZE: f64 = 28.0;
const ELEMENT_TABLE_SIZE: f64 = 20.0;

#[derive(Clone, Copy)]
pub(crate) struct PptxReport {
    pub(crate) pictures: usize,
    pub(crate) tables: usize,
    pub(crate) dropped: usize,
}

pub(crate) struct PptxImport {
    pub(crate) deck: Value,
    pub(crate) images: Vec<(String, Vec<u8>)>,
    pub(crate) report: PptxReport,
}

fn map_archive_err(e: ArchiveError) -> OfficeError {
    match e {
        ArchiveError::TooLarge => OfficeError::TooLarge,
        ArchiveError::Unsupported => OfficeError::NeedsHost,
        ArchiveError::Unsafe | ArchiveError::Invalid => OfficeError::Invalid,
    }
}

fn clip_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn parse_srgb_hex(val: Option<&str>) -> Option<String> {
    let raw = val?.trim().trim_start_matches('#');
    if raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("#{}", raw.to_ascii_lowercase()))
    } else {
        None
    }
}

fn solid_or_grad_color(node: &XmlNode) -> Option<String> {
    if let Some(sf) = node.child("solidFill")
        && let Some(c) = sf
            .child("srgbClr")
            .and_then(|n| parse_srgb_hex(n.attr("val")))
    {
        return Some(c);
    }
    if let Some(gf) = node.child("gradFill")
        && let Some(gs) = gf.find("gs")
        && let Some(c) = gs
            .child("srgbClr")
            .and_then(|n| parse_srgb_hex(n.attr("val")))
    {
        return Some(c);
    }
    None
}

fn shape_kind_from_prst(prst: &str) -> Option<&'static str> {
    match prst {
        "rect" => Some("rect"),
        "roundRect" => Some("round-rect"),
        "ellipse" => Some("ellipse"),
        "line" | "straightConnector1" => Some("line"),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct XfrmPt {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn parse_xfrm(node: &XmlNode) -> Option<XfrmPt> {
    let off = node.child("off")?;
    let ext = node.child("ext")?;
    let x = off.attr("x")?.parse::<f64>().ok()? / EMU_PER_PT;
    let y = off.attr("y")?.parse::<f64>().ok()? / EMU_PER_PT;
    let w = ext.attr("cx")?.parse::<f64>().ok()? / EMU_PER_PT;
    let h = ext.attr("cy")?.parse::<f64>().ok()? / EMU_PER_PT;
    if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() {
        Some(XfrmPt { x, y, w, h })
    } else {
        None
    }
}

fn parse_group_ch_xfrm(node: &XmlNode) -> Option<XfrmPt> {
    let off = node.child("chOff")?;
    let ext = node.child("chExt")?;
    let x = off.attr("x")?.parse::<f64>().ok()? / EMU_PER_PT;
    let y = off.attr("y")?.parse::<f64>().ok()? / EMU_PER_PT;
    let w = ext.attr("cx")?.parse::<f64>().ok()? / EMU_PER_PT;
    let h = ext.attr("cy")?.parse::<f64>().ok()? / EMU_PER_PT;
    if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() {
        Some(XfrmPt { x, y, w, h })
    } else {
        None
    }
}

fn parse_layout_placeholders(layout: &XmlNode) -> HashMap<(String, String), XfrmPt> {
    let mut map = HashMap::new();
    let Some(sp_tree) = layout.child("cSld").and_then(|c| c.child("spTree")) else {
        return map;
    };
    for sp in sp_tree.children("sp") {
        let ph = sp
            .child("nvSpPr")
            .and_then(|n| n.child("nvPr"))
            .and_then(|n| n.child("ph"));
        let Some(ph_node) = ph else {
            continue;
        };
        let ph_type = ph_node.attr("type").unwrap_or("").to_owned();
        let ph_idx = ph_node.attr("idx").unwrap_or("").to_owned();
        if let Some(xfrm) = sp
            .child("spPr")
            .and_then(|s| s.child("xfrm"))
            .and_then(parse_xfrm)
        {
            map.insert((ph_type, ph_idx), xfrm);
        }
    }
    map
}

struct ParsedTextBody {
    text: String,
    size_px: Option<f64>,
    bold: bool,
    italic: bool,
    color: Option<String>,
    align: Option<&'static str>,
    valign: Option<&'static str>,
    bullets: bool,
}

fn parse_tx_body(tx_body: &XmlNode, sx: f64) -> ParsedTextBody {
    let valign = tx_body
        .child("bodyPr")
        .and_then(|b| b.attr("anchor"))
        .and_then(|a| match a {
            "ctr" => Some("middle"),
            "b" => Some("bottom"),
            _ => None,
        });
    let mut lines: Vec<String> = Vec::new();
    let mut align: Option<&'static str> = None;
    let mut bullets = false;
    let mut styled = false;
    let mut size_px: Option<f64> = None;
    let mut bold = false;
    let mut italic = false;
    let mut color: Option<String> = None;

    for p in tx_body.children("p") {
        if let Some(ppr) = p.child("pPr") {
            if align.is_none() {
                align = match ppr.attr("algn") {
                    Some("ctr") => Some("center"),
                    Some("r") => Some("right"),
                    Some("l") => Some("left"),
                    _ => None,
                };
            }
            if ppr.child("buNone").is_none()
                && (ppr.child("buChar").is_some() || ppr.child("buAutoNum").is_some())
            {
                bullets = true;
            }
        }
        let mut line = String::new();
        for ch in &p.children {
            match ch.name.as_str() {
                "r" => {
                    if !styled && let Some(rpr) = ch.child("rPr") {
                        if let Some(sz) = rpr.attr("sz").and_then(|s| s.parse::<f64>().ok())
                            && sz.is_finite()
                            && sz > 0.0
                        {
                            let px = ((sz / 100.0) * sx * 10.0).round() / 10.0;
                            size_px = Some(px.clamp(SLIDE_MIN_SIZE, SLIDE_MAX_SIZE));
                        }
                        if rpr.attr("b") == Some("1") || rpr.attr("b") == Some("true") {
                            bold = true;
                        }
                        if rpr.attr("i") == Some("1") || rpr.attr("i") == Some("true") {
                            italic = true;
                        }
                        color = solid_or_grad_color(rpr);
                        styled = true;
                    }
                    if let Some(t) = ch.child("t") {
                        line.push_str(&t.text);
                    }
                }
                "fld" => {
                    if let Some(t) = ch.child("t") {
                        line.push_str(&t.text);
                    }
                }
                "br" => line.push('\n'),
                _ => {}
            }
        }
        lines.push(line);
    }

    let text = lines.join("\n").trim_end().to_owned();
    let final_align = match align {
        Some("center" | "right") => align,
        _ => None,
    };
    ParsedTextBody {
        text,
        size_px,
        bold,
        italic,
        color,
        align: final_align,
        valign,
        bullets,
    }
}

fn parse_chart_as_table(chart_root: &XmlNode) -> Option<Vec<Vec<String>>> {
    let plot_area = chart_root.child("chart")?.child("plotArea")?;
    let plot = plot_area.children.iter().find(|c| {
        matches!(
            c.name.as_str(),
            "barChart"
                | "bar3DChart"
                | "lineChart"
                | "line3DChart"
                | "areaChart"
                | "area3DChart"
                | "pieChart"
                | "pie3DChart"
                | "doughnutChart"
                | "radarChart"
                | "scatterChart"
                | "bubbleChart"
        )
    })?;
    if matches!(plot.name.as_str(), "scatterChart" | "bubbleChart") {
        return None;
    }

    let mut series_list: Vec<(String, BTreeMap<usize, String>, BTreeMap<usize, String>)> =
        Vec::new();
    for ser in plot.children("ser").take(SLIDE_MAX_TABLE_COLS - 1) {
        let name = ser
            .child("tx")
            .and_then(|tx| tx.find("v"))
            .map(|v| v.text.clone())
            .unwrap_or_default();
        let mut xlabels = BTreeMap::new();
        if let Some(cat) = ser.child("cat") {
            let level = cat.find("lvl").unwrap_or(cat);
            let mut pts = Vec::new();
            level.find_all("pt", &mut pts);
            for pt in pts {
                if let Some(idx) = pt.attr("idx").and_then(|s| s.parse::<usize>().ok())
                    && let Some(v) = pt.child("v")
                {
                    xlabels.insert(idx, v.text.clone());
                }
            }
        }
        let mut vals = BTreeMap::new();
        if let Some(val_node) = ser.child("val") {
            let mut pts = Vec::new();
            val_node.find_all("pt", &mut pts);
            for pt in pts {
                if let Some(idx) = pt.attr("idx").and_then(|s| s.parse::<usize>().ok())
                    && let Some(v) = pt.child("v")
                {
                    vals.insert(idx, v.text.clone());
                }
            }
        }
        series_list.push((name, xlabels, vals));
    }
    if series_list.is_empty() || series_list.iter().all(|(_, _, v)| v.is_empty()) {
        return None;
    }
    let mut indices = BTreeSet::new();
    for (_, xl, vl) in &series_list {
        for &k in xl.keys() {
            indices.insert(k);
        }
        for &k in vl.keys() {
            indices.insert(k);
        }
    }
    let mut rows = Vec::new();
    let mut header = vec![String::new()];
    for (name, _, _) in &series_list {
        header.push(clip_chars(name, SLIDE_MAX_CELL));
    }
    rows.push(header);
    for idx in indices.into_iter().take(SLIDE_MAX_TABLE_ROWS - 1) {
        let label = series_list
            .iter()
            .find_map(|(_, xl, _)| xl.get(&idx))
            .cloned()
            .unwrap_or_else(|| idx.to_string());
        let mut row = vec![clip_chars(&label, SLIDE_MAX_CELL)];
        for (_, _, vl) in &series_list {
            row.push(clip_chars(
                vl.get(&idx).map(String::as_str).unwrap_or(""),
                SLIDE_MAX_CELL,
            ));
        }
        rows.push(row);
    }
    Some(rows)
}

struct PptxMapper<'a> {
    archive: &'a OfficeArchive,
    sx: f64,
    sy: f64,
    slide_w: f64,
    slide_h: f64,
    images: Vec<(String, Vec<u8>)>,
    report: PptxReport,
}

impl<'a> PptxMapper<'a> {
    fn map_box(&self, xfrm: XfrmPt) -> (f64, f64, f64, f64) {
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let x = round2((xfrm.x * self.sx).clamp(-SLIDE_MAX_BOX_PX, SLIDE_MAX_BOX_PX));
        let y = round2((xfrm.y * self.sy).clamp(-SLIDE_MAX_BOX_PX, SLIDE_MAX_BOX_PX));
        let w = round2((xfrm.w * self.sx).clamp(1.0, SLIDE_MAX_BOX_PX));
        let h = round2((xfrm.h * self.sy).clamp(1.0, SLIDE_MAX_BOX_PX));
        (x, y, w, h)
    }

    fn save_picture(
        &mut self,
        rels: &HashMap<String, RelEntry>,
        rid: &str,
        slide_num: usize,
    ) -> Option<String> {
        let rel = rels.get(rid).filter(|r| !r.external)?;
        let bytes = self.archive.get(&rel.target)?;
        let (ext, _, _) = inspect_image(bytes)?;
        let path = format!("images/slide-{slide_num}-{}.{ext}", self.images.len() + 1);
        self.images.push((path.clone(), bytes.to_vec()));
        Some(path)
    }

    fn resolve_diagram_drawing(
        &self,
        node: &XmlNode,
        rels: &HashMap<String, RelEntry>,
    ) -> Option<String> {
        let rel_ids = node.find("relIds");
        let is_diagram_uri = node
            .find("graphicData")
            .and_then(|gd| gd.attr("uri"))
            .is_some_and(|u| u.ends_with("/diagram"));
        if rel_ids.is_none() && !is_diagram_uri {
            return None;
        }
        if let Some(ri) = rel_ids
            && let Some(dm_id) = ri.attr_prefixed("r", "dm").or_else(|| ri.attr("dm"))
            && let Some(dm_rel) = rels.get(dm_id).filter(|r| !r.external)
            && let Ok(Some(dm_root)) = self.archive.read_xml(&dm_rel.target)
            && let Some(ext) = dm_root.find("dataModelExt")
            && let Some(draw_rid) = ext.attr("relId")
            && let Some(draw_rel) = rels.get(draw_rid).filter(|r| !r.external)
        {
            return Some(draw_rel.target.clone());
        }
        let mut drawing_rels = rels
            .values()
            .filter(|r| !r.external && r.rel_type.ends_with("/diagramDrawing"));
        let first = drawing_rels.next()?;
        if drawing_rels.next().is_some() {
            return None;
        }
        Some(first.target.clone())
    }

    fn map_tree(
        &mut self,
        nodes: &[XmlNode],
        rels: &HashMap<String, RelEntry>,
        layout_ph: &HashMap<(String, String), XfrmPt>,
        slide_num: usize,
        tx: (f64, f64, f64, f64), // (dx, dy, scale_x, scale_y)
        out: &mut Vec<Value>,
    ) {
        for node in nodes {
            match node.name.as_str() {
                "nvGrpSpPr" | "grpSpPr" => continue,
                "AlternateContent" => {
                    if let Some(choice) = node.child("Choice") {
                        self.map_tree(&choice.children, rels, layout_ph, slide_num, tx, out);
                    }
                }
                "grpSp" => {
                    let grp_xfrm = node.child("grpSpPr").and_then(|g| g.child("xfrm"));
                    let next_tx = if let Some(gx) = grp_xfrm
                        && let Some(outer) = parse_xfrm(gx)
                        && let Some(inner) = parse_group_ch_xfrm(gx)
                        && inner.w > 0.0
                        && inner.h > 0.0
                    {
                        let sx = (outer.w / inner.w) * tx.2;
                        let sy = (outer.h / inner.h) * tx.3;
                        let dx = tx.0 + outer.x * tx.2 - inner.x * sx;
                        let dy = tx.1 + outer.y * tx.3 - inner.y * sy;
                        (dx, dy, sx, sy)
                    } else {
                        tx
                    };
                    self.map_tree(&node.children, rels, layout_ph, slide_num, next_tx, out);
                }
                "sp" => {
                    let nv = node.child("nvSpPr");
                    let name = nv
                        .and_then(|n| n.child("cNvPr"))
                        .and_then(|c| c.attr("name"))
                        .unwrap_or("");
                    let ph_node = nv.and_then(|n| n.child("nvPr")).and_then(|n| n.child("ph"));
                    let ph_type = ph_node.and_then(|p| p.attr("type")).unwrap_or("");
                    let ph_idx = ph_node.and_then(|p| p.attr("idx")).unwrap_or("");

                    let raw_xfrm = node
                        .child("spPr")
                        .and_then(|s| s.child("xfrm"))
                        .and_then(parse_xfrm)
                        .or_else(|| {
                            layout_ph
                                .get(&(ph_type.to_owned(), ph_idx.to_owned()))
                                .or_else(|| layout_ph.get(&(ph_type.to_owned(), String::new())))
                                .copied()
                        })
                        .unwrap_or(XfrmPt {
                            x: 0.0,
                            y: 0.0,
                            w: 100.0,
                            h: 40.0,
                        });
                    let mapped_xfrm = XfrmPt {
                        x: tx.0 + raw_xfrm.x * tx.2,
                        y: tx.1 + raw_xfrm.y * tx.3,
                        w: raw_xfrm.w * tx.2,
                        h: raw_xfrm.h * tx.3,
                    };
                    let (x, y, w, h) = self.map_box(mapped_xfrm);

                    let sp_pr = node.child("spPr");
                    let pic_path = sp_pr
                        .and_then(|s| s.child("blipFill"))
                        .and_then(|b| b.child("blip"))
                        .and_then(|b| b.attr_prefixed("r", "embed").or_else(|| b.attr("embed")))
                        .and_then(|rid| self.save_picture(rels, rid, slide_num));
                    if let Some(ref p) = pic_path {
                        out.push(json!({
                            "type": "image",
                            "x": x, "y": y, "w": w, "h": h,
                            "image": p,
                        }));
                        self.report.pictures += 1;
                    }

                    let prst = sp_pr
                        .and_then(|s| s.child("prstGeom"))
                        .and_then(|g| g.attr("prst"));
                    let is_text_box = nv
                        .and_then(|n| n.child("cNvSpPr"))
                        .and_then(|c| c.attr("txBox"))
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    let kind = if is_text_box {
                        Some("rect")
                    } else {
                        prst.and_then(shape_kind_from_prst)
                    };
                    let fill = if pic_path.is_some() {
                        None
                    } else {
                        sp_pr.and_then(solid_or_grad_color)
                    };
                    let line = sp_pr
                        .and_then(|s| s.child("ln"))
                        .filter(|ln| ln.child("noFill").is_none())
                        .and_then(solid_or_grad_color);

                    let parsed_text = node.child("txBody").map(|tb| parse_tx_body(tb, self.sx));
                    let text = parsed_text
                        .as_ref()
                        .map(|pt| clip_chars(&pt.text, SLIDE_MAX_ELEMENT_TEXT))
                        .unwrap_or_default();

                    let add_text_style = |obj: &mut Map<String, Value>, pt: &ParsedTextBody| {
                        if let Some(sz) = pt.size_px {
                            obj.insert("size".into(), json!(sz));
                        }
                        if pt.bold {
                            obj.insert("bold".into(), json!(true));
                        }
                        if pt.italic {
                            obj.insert("italic".into(), json!(true));
                        }
                        if let Some(ref c) = pt.color {
                            obj.insert("color".into(), json!(c));
                        }
                        if let Some(al) = pt.align {
                            obj.insert("align".into(), json!(al));
                        }
                        if let Some(va) = pt.valign {
                            obj.insert("valign".into(), json!(va));
                        }
                        if pt.bullets {
                            obj.insert("bullets".into(), json!(true));
                        }
                    };

                    if (fill.is_some() || line.is_some())
                        && let Some(sk) = kind
                    {
                        let mut el = Map::new();
                        el.insert("type".into(), json!("shape"));
                        el.insert("x".into(), json!(x));
                        el.insert("y".into(), json!(y));
                        el.insert("w".into(), json!(w));
                        el.insert("h".into(), json!(h));
                        el.insert("shape".into(), json!(sk));
                        if let Some(f) = fill {
                            el.insert("fill".into(), json!(f));
                        }
                        if let Some(l) = line {
                            el.insert("line".into(), json!(l));
                        }
                        if !text.trim().is_empty() {
                            el.insert("text".into(), json!(text));
                            if let Some(ref pt) = parsed_text {
                                add_text_style(&mut el, pt);
                            }
                        }
                        out.push(Value::Object(el));
                    } else if !text.trim().is_empty() {
                        let lower_name = name.to_lowercase();
                        let titled = matches!(ph_type, "title" | "ctrTitle")
                            || lower_name.starts_with("title")
                            || lower_name.starts_with("ctrtitle")
                            || name.starts_with("标题");
                        let mut el = Map::new();
                        el.insert("type".into(), json!("text"));
                        el.insert("x".into(), json!(x));
                        el.insert("y".into(), json!(y));
                        el.insert("w".into(), json!(w));
                        el.insert("h".into(), json!(h));
                        el.insert("text".into(), json!(text));
                        if let Some(ref pt) = parsed_text {
                            add_text_style(&mut el, pt);
                        }
                        if titled {
                            el.insert("role".into(), json!("title"));
                        }
                        out.push(Value::Object(el));
                    } else if pic_path.is_none()
                        && kind.is_none()
                        && (fill.is_some() || line.is_some())
                    {
                        self.report.dropped += 1;
                    }
                }
                "cxnSp" => {
                    if let Some(sp_pr) = node.child("spPr")
                        && let Some(raw_xfrm) = sp_pr.child("xfrm").and_then(parse_xfrm)
                    {
                        let mapped_xfrm = XfrmPt {
                            x: tx.0 + raw_xfrm.x * tx.2,
                            y: tx.1 + raw_xfrm.y * tx.3,
                            w: raw_xfrm.w * tx.2,
                            h: raw_xfrm.h * tx.3,
                        };
                        let (x, y, w, h) = self.map_box(mapped_xfrm);
                        let line = sp_pr.child("ln").and_then(solid_or_grad_color);
                        let mut el = Map::new();
                        el.insert("type".into(), json!("shape"));
                        el.insert("x".into(), json!(x));
                        el.insert("y".into(), json!(y));
                        el.insert("w".into(), json!(w));
                        el.insert("h".into(), json!(h));
                        el.insert("shape".into(), json!("line"));
                        if let Some(l) = line {
                            el.insert("line".into(), json!(l));
                        }
                        out.push(Value::Object(el));
                    }
                }
                "pic" => {
                    let has_media = node.find("videoFile").is_some()
                        || node.find("audioFile").is_some()
                        || node.find("media").is_some();
                    if has_media {
                        self.report.dropped += 1;
                        continue;
                    }
                    let raw_xfrm = node
                        .child("spPr")
                        .and_then(|s| s.child("xfrm"))
                        .and_then(parse_xfrm)
                        .unwrap_or(XfrmPt {
                            x: 0.0,
                            y: 0.0,
                            w: 100.0,
                            h: 100.0,
                        });
                    let mapped_xfrm = XfrmPt {
                        x: tx.0 + raw_xfrm.x * tx.2,
                        y: tx.1 + raw_xfrm.y * tx.3,
                        w: raw_xfrm.w * tx.2,
                        h: raw_xfrm.h * tx.3,
                    };
                    let (x, y, w, h) = self.map_box(mapped_xfrm);
                    let rid = node
                        .child("blipFill")
                        .and_then(|b| b.child("blip"))
                        .and_then(|b| b.attr_prefixed("r", "embed").or_else(|| b.attr("embed")));
                    if let Some(id) = rid
                        && let Some(path) = self.save_picture(rels, id, slide_num)
                    {
                        out.push(json!({
                            "type": "image",
                            "x": x, "y": y, "w": w, "h": h,
                            "image": path,
                        }));
                    } else {
                        self.report.dropped += 1;
                    }
                }
                "graphicFrame" => {
                    let raw_xfrm = node.child("xfrm").and_then(parse_xfrm).unwrap_or(XfrmPt {
                        x: 0.0,
                        y: 0.0,
                        w: 200.0,
                        h: 120.0,
                    });
                    let mapped_xfrm = XfrmPt {
                        x: tx.0 + raw_xfrm.x * tx.2,
                        y: tx.1 + raw_xfrm.y * tx.3,
                        w: raw_xfrm.w * tx.2,
                        h: raw_xfrm.h * tx.3,
                    };
                    let (x, y, w, h) = self.map_box(mapped_xfrm);

                    if let Some(tbl) = node.find("tbl") {
                        let mut rows: Vec<Vec<String>> = Vec::new();
                        for tr in tbl.children("tr").take(SLIDE_MAX_TABLE_ROWS) {
                            let mut cells = Vec::new();
                            for tc in tr.children("tc").take(SLIDE_MAX_TABLE_COLS) {
                                let text = tc
                                    .child("txBody")
                                    .map(|tb| parse_tx_body(tb, self.sx).text.replace('\n', " "))
                                    .unwrap_or_default();
                                cells.push(clip_chars(&text, SLIDE_MAX_CELL));
                            }
                            rows.push(cells);
                        }
                        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
                        if width == 0 {
                            self.report.dropped += 1;
                        } else {
                            for r in &mut rows {
                                while r.len() < width {
                                    r.push(String::new());
                                }
                            }
                            out.push(json!({
                                "type": "table",
                                "x": x, "y": y, "w": w, "h": h,
                                "rows": rows,
                            }));
                        }
                    } else if let Some(chart_el) = node.find("chart")
                        && let Some(cid) = chart_el
                            .attr_prefixed("r", "id")
                            .or_else(|| chart_el.attr("id"))
                        && let Some(crel) = rels.get(cid).filter(|r| !r.external)
                        && let Ok(Some(chart_root)) = self.archive.read_xml(&crel.target)
                        && let Some(rows) = parse_chart_as_table(&chart_root)
                    {
                        out.push(json!({
                            "type": "table",
                            "x": x, "y": y, "w": w, "h": h,
                            "rows": rows,
                        }));
                        self.report.tables += 1;
                    } else if let Some(drawing_part) = self.resolve_diagram_drawing(node, rels)
                        && let Ok(Some(drawing_root)) = self.archive.read_xml(&drawing_part)
                        && let Some(sp_tree) = drawing_root.find("spTree")
                    {
                        let draw_rels = self.archive.relations(&drawing_part).unwrap_or_default();
                        let before = out.len();
                        let dgm_tx = (
                            tx.0 + raw_xfrm.x * tx.2,
                            tx.1 + raw_xfrm.y * tx.3,
                            tx.2,
                            tx.3,
                        );
                        self.map_tree(
                            &sp_tree.children,
                            &draw_rels,
                            &HashMap::new(),
                            slide_num,
                            dgm_tx,
                            out,
                        );
                        if out.len() == before {
                            self.report.dropped += 1;
                        }
                    } else {
                        self.report.dropped += 1;
                    }
                }
                _ => {
                    self.report.dropped += 1;
                }
            }
        }
    }

    fn map_slide(&mut self, slide_part: &str, slide_num: usize) -> Result<Value, OfficeError> {
        let slide_root = self
            .archive
            .read_xml(slide_part)
            .map_err(map_archive_err)?
            .ok_or(OfficeError::Invalid)?;
        let slide_rels = self
            .archive
            .relations(slide_part)
            .map_err(map_archive_err)?;

        let layout_ph = slide_rels
            .values()
            .find(|r| !r.external && r.rel_type.ends_with("/slideLayout"))
            .and_then(|r| self.archive.read_xml(&r.target).ok().flatten())
            .map(|n| parse_layout_placeholders(&n))
            .unwrap_or_default();

        let mut elements = Vec::new();
        if let Some(bg_pr) = slide_root
            .child("cSld")
            .and_then(|c| c.child("bg"))
            .and_then(|b| b.child("bgPr"))
        {
            if let Some(rid) = bg_pr
                .child("blipFill")
                .and_then(|b| b.child("blip"))
                .and_then(|b| b.attr_prefixed("r", "embed").or_else(|| b.attr("embed")))
                && let Some(path) = self.save_picture(&slide_rels, rid, slide_num)
            {
                elements.push(json!({
                    "type": "image",
                    "x": 0.0, "y": 0.0, "w": self.slide_w, "h": self.slide_h,
                    "image": path,
                }));
            } else if let Some(fill) = solid_or_grad_color(bg_pr)
                && fill != "#ffffff"
            {
                elements.push(json!({
                    "type": "shape",
                    "x": 0.0, "y": 0.0, "w": self.slide_w, "h": self.slide_h,
                    "shape": "rect",
                    "fill": fill,
                }));
            }
        }

        if let Some(sp_tree) = slide_root.child("cSld").and_then(|c| c.child("spTree")) {
            self.map_tree(
                &sp_tree.children,
                &slide_rels,
                &layout_ph,
                slide_num,
                (0.0, 0.0, 1.0, 1.0),
                &mut elements,
            );
        }

        mark_title(&mut elements, self.slide_h);
        if elements.len() > SLIDE_MAX_ELEMENTS {
            self.report.dropped += elements.len() - SLIDE_MAX_ELEMENTS;
            elements.truncate(SLIDE_MAX_ELEMENTS);
        }

        let notes = slide_rels
            .values()
            .find(|r| !r.external && r.rel_type.ends_with("/notesSlide"))
            .and_then(|r| self.archive.read_xml(&r.target).ok().flatten())
            .map(|nr| extract_notes_text(&nr))
            .unwrap_or_default();

        let mut slide_obj = Map::new();
        slide_obj.insert("layout".into(), json!("blank"));
        slide_obj.insert("elements".into(), Value::Array(elements));
        if !notes.is_empty() {
            slide_obj.insert("notes".into(), json!(clip_chars(&notes, SLIDE_MAX_NOTES)));
        }
        Ok(Value::Object(slide_obj))
    }
}

fn mark_title(elements: &mut [Value], slide_h: f64) {
    let has_title = elements.iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("text")
            && e.get("role").and_then(Value::as_str) == Some("title")
    });
    if has_title {
        return;
    }
    let mut best_idx: Option<usize> = None;
    let mut best_size: f64 = -1.0;
    for (idx, el) in elements.iter().enumerate() {
        if el.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let y = el.get("y").and_then(Value::as_f64).unwrap_or(f64::MAX);
        let text = el.get("text").and_then(Value::as_str).unwrap_or("");
        if y > slide_h / 3.0 || text.trim().is_empty() || text.chars().count() > 200 {
            continue;
        }
        let sz = el.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        if best_idx.is_none() || sz > best_size {
            best_idx = Some(idx);
            best_size = sz;
        }
    }
    if let Some(idx) = best_idx
        && let Some(obj) = elements[idx].as_object_mut()
    {
        obj.insert("role".into(), json!("title"));
    }
}

fn extract_notes_text(notes_root: &XmlNode) -> String {
    let Some(sp_tree) = notes_root.child("cSld").and_then(|c| c.child("spTree")) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for sp in sp_tree.children("sp") {
        let ph_type = sp
            .child("nvSpPr")
            .and_then(|n| n.child("nvPr"))
            .and_then(|n| n.child("ph"))
            .and_then(|p| p.attr("type"));
        if ph_type == Some("sldNum") {
            continue;
        }
        if let Some(tb) = sp.child("txBody") {
            let t = parse_tx_body(tb, 1.0).text.trim().to_owned();
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    parts.join("\n").trim().to_owned()
}

pub(crate) fn read_pptx_deck(bytes: &[u8]) -> Result<PptxImport, OfficeError> {
    let archive = OfficeArchive::open(bytes).map_err(map_archive_err)?;
    let pres_root = archive
        .read_xml("ppt/presentation.xml")
        .map_err(map_archive_err)?
        .filter(|n| n.name == "presentation")
        .ok_or(OfficeError::Invalid)?;
    let pres_rels = archive
        .relations("ppt/presentation.xml")
        .map_err(map_archive_err)?;

    let (width_pt, height_pt) = pres_root
        .child("sldSz")
        .and_then(|sz| {
            let cx = sz.attr("cx")?.parse::<f64>().ok()? / EMU_PER_PT;
            let cy = sz.attr("cy")?.parse::<f64>().ok()? / EMU_PER_PT;
            (cx > 0.0 && cy > 0.0).then_some((cx, cy))
        })
        .unwrap_or((720.0, 405.0));

    let ratio = width_pt / height_pt;
    let is_4_3 = (ratio - (4.0 / 3.0)).abs() < (ratio - (16.0 / 9.0)).abs();
    let (target_w, target_h) = if is_4_3 {
        (960.0, 720.0)
    } else {
        (1280.0, 720.0)
    };

    let slide_parts: Vec<String> = pres_root
        .child("sldIdLst")
        .map(|lst| {
            lst.children("sldId")
                .filter_map(|sid| {
                    let rid = sid.attr_prefixed("r", "id").or_else(|| sid.attr("id"))?;
                    pres_rels
                        .get(rid)
                        .filter(|r| !r.external)
                        .map(|r| r.target.clone())
                })
                .take(SLIDE_MAX_SLIDES)
                .collect()
        })
        .unwrap_or_default();

    let mut mapper = PptxMapper {
        archive: &archive,
        sx: target_w / width_pt,
        sy: target_h / height_pt,
        slide_w: target_w,
        slide_h: target_h,
        images: Vec::new(),
        report: PptxReport {
            pictures: 0,
            tables: 0,
            dropped: 0,
        },
    };

    let mut slides = Vec::with_capacity(slide_parts.len().max(1));
    for (idx, part) in slide_parts.iter().enumerate() {
        slides.push(mapper.map_slide(part, idx + 1)?);
    }
    if slides.is_empty() {
        slides.push(json!({ "layout": "blank", "elements": [] }));
    }

    let mut deck_obj = Map::new();
    if is_4_3 {
        deck_obj.insert("aspect".into(), json!("4:3"));
    }
    deck_obj.insert("slides".into(), Value::Array(slides));
    let deck = Value::Object(deck_obj);

    let written = format!(
        "{}\n",
        serde_json::to_string_pretty(&deck).map_err(|_| OfficeError::Invalid)?
    );
    let img_set: HashSet<String> = mapper.images.iter().map(|(p, _)| p.clone()).collect();
    if parse_deck_validate(&written, &img_set).is_err() {
        return Err(OfficeError::Invalid);
    }
    let file_count = 1 + mapper.images.len();
    if file_count > VERSION_FILES {
        return Err(OfficeError::TooMany);
    }
    if written.len() > MAX_DISK_FILE_BYTES {
        return Err(OfficeError::TooLarge);
    }
    let mut total = written.len();
    for (_, data) in &mapper.images {
        if data.len() > MAX_DISK_FILE_BYTES {
            return Err(OfficeError::TooLarge);
        }
        total = total.saturating_add(data.len());
        if total > MAX_VERSION_BYTES {
            return Err(OfficeError::TooLarge);
        }
    }

    Ok(PptxImport {
        deck,
        images: mapper.images,
        report: mapper.report,
    })
}

pub(crate) fn pptx_summary(bytes: &[u8]) -> Result<Value, OfficeError> {
    let read = read_pptx_deck(bytes)?;
    let slides = read
        .deck
        .get("slides")
        .and_then(Value::as_array)
        .ok_or(OfficeError::Invalid)?;
    let mut pictures = HashSet::new();
    let mut notes = 0usize;
    for slide in slides {
        if slide
            .get("notes")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            notes += 1;
        }
        if let Some(img) = slide.get("image").and_then(Value::as_str) {
            pictures.insert(img.to_owned());
        }
        if let Some(els) = slide.get("elements").and_then(Value::as_array) {
            for el in els {
                if el.get("type").and_then(Value::as_str) == Some("image")
                    && let Some(img) = el.get("image").and_then(Value::as_str)
                {
                    pictures.insert(img.to_owned());
                }
            }
        }
    }
    Ok(json!({
        "format": "pptx",
        "slides": slides.len(),
        "pictures": pictures.len(),
        "notes": notes,
        "asPictures": read.report.pictures,
        "asTables": read.report.tables,
        "dropped": read.report.dropped,
    }))
}

// ---------------------------------------------------------------------------
// PPTX Writer (slides.json + images/* -> .pptx OOXML archive)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct DeckPalette {
    background: &'static str,
    text: &'static str,
    muted: &'static str,
    accent: &'static str,
    surface: &'static str,
    line: &'static str,
}

const LIGHT_PALETTE: DeckPalette = DeckPalette {
    background: "FFFFFF",
    text: "1B1E23",
    muted: "5D6672",
    accent: "D9590F",
    surface: "F3F4F6",
    line: "DDE0E5",
};

const DARK_PALETTE: DeckPalette = DeckPalette {
    background: "16181C",
    text: "F2F3F5",
    muted: "A4ABB5",
    accent: "FF8D4D",
    surface: "22252B",
    line: "363A41",
};

#[derive(Clone, Copy)]
struct BoxIn {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn in_to_emu(v: f64) -> i64 {
    (v * EMU_PER_INCH).round() as i64
}

fn hex_clean(c: &str) -> String {
    c.trim_start_matches('#').to_ascii_uppercase()
}

fn deck_has_diagrams(deck: &Value) -> bool {
    let Some(slides) = deck.get("slides").and_then(Value::as_array) else {
        return false;
    };
    for slide in slides {
        if slide.get("layout").and_then(Value::as_str) == Some("diagram")
            || slide.get("diagram").is_some_and(|v| !v.is_null())
        {
            return true;
        }
        if let Some(els) = slide.get("elements").and_then(Value::as_array)
            && els
                .iter()
                .any(|e| e.get("type").and_then(Value::as_str) == Some("diagram"))
        {
            return true;
        }
    }
    false
}

struct PptxSlideBuilder<'a> {
    palette: DeckPalette,
    images: &'a HashMap<String, Vec<u8>>,
    height_in: f64,
    inch_per_px: f64,
    placed: HashMap<String, BoxIn>,
    shapes_xml: String,
    next_shape_id: usize,
    slide_rels: Vec<(String, String, String)>,
    next_rel_id: usize,
    media: &'a mut Vec<(String, Vec<u8>)>,
    media_exts: &'a mut HashSet<String>,
}

impl<'a> PptxSlideBuilder<'a> {
    fn next_id(&mut self) -> usize {
        let id = self.next_shape_id;
        self.next_shape_id += 1;
        id
    }

    fn box_from_px(&self, obj: &Map<String, Value>) -> BoxIn {
        BoxIn {
            x: obj.get("x").and_then(Value::as_f64).unwrap_or(0.0) * self.inch_per_px,
            y: obj.get("y").and_then(Value::as_f64).unwrap_or(0.0) * self.inch_per_px,
            w: obj.get("w").and_then(Value::as_f64).unwrap_or(100.0) * self.inch_per_px,
            h: obj.get("h").and_then(Value::as_f64).unwrap_or(40.0) * self.inch_per_px,
        }
    }

    fn pt_of_px(&self, px: f64) -> i64 {
        ((px * self.inch_per_px * 72.0 * 10.0).round() * 10.0) as i64
    }

    fn at(&self, part: &str, fallback: BoxIn) -> BoxIn {
        self.placed.get(part).copied().unwrap_or(fallback)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_text_box(
        &mut self,
        b: BoxIn,
        paragraphs: &[(&str, i64, bool, bool, &str, bool, usize)], // (text, sz100, bold, italic, hex, bullet, indent_lvl)
        align: &str,
        valign: &str,
        fill: Option<&str>,
        line: Option<&str>,
        prst: &str,
    ) {
        let id = self.next_id();
        let x = in_to_emu(b.x);
        let y = in_to_emu(b.y);
        let cx = in_to_emu(b.w).max(1);
        let cy = in_to_emu(b.h).max(1);
        let fill_xml = match fill {
            Some(c) => format!("<a:solidFill><a:srgbClr val=\"{c}\"/></a:solidFill>"),
            None => "<a:noFill/>".to_owned(),
        };
        let line_xml = match line {
            Some(c) => format!(
                "<a:ln w=\"12700\"><a:solidFill><a:srgbClr val=\"{c}\"/></a:solidFill></a:ln>"
            ),
            None => "<a:ln><a:noFill/></a:ln>".to_owned(),
        };
        let anchor = match valign {
            "middle" => "ctr",
            "bottom" => "b",
            _ => "t",
        };
        let algn = match align {
            "center" => "ctr",
            "right" => "r",
            _ => "l",
        };
        let mut body = String::new();
        for &(text, sz100, bold, italic, color, bullet, lvl) in paragraphs {
            let b_attr = if bold { " b=\"1\"" } else { "" };
            let i_attr = if italic { " i=\"1\"" } else { "" };
            let lvl_attr = if lvl > 0 {
                format!(" lvl=\"{lvl}\"")
            } else {
                String::new()
            };
            let bu = if bullet {
                "<a:buChar char=\"&#x2022;\"/>"
            } else {
                "<a:buNone/>"
            };
            body.push_str(&format!(
                "<a:p><a:pPr algn=\"{algn}\"{lvl_attr}>{bu}</a:pPr><a:r><a:rPr lang=\"en-US\" sz=\"{sz100}\"{b_attr}{i_attr}><a:solidFill><a:srgbClr val=\"{color}\"/></a:solidFill><a:latin typeface=\"Arial\"/></a:rPr><a:t>{}</a:t></a:r></a:p>",
                escape_xml(text)
            ));
        }
        if body.is_empty() {
            body.push_str("<a:p><a:endParaRPr lang=\"en-US\"/></a:p>");
        }
        self.shapes_xml.push_str(&format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"Shape {id}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"{prst}\"><a:avLst/></a:prstGeom>{fill_xml}{line_xml}</p:spPr><p:txBody><a:bodyPr anchor=\"{anchor}\" wrap=\"square\"/><a:lstStyle/>{body}</p:txBody></p:sp>"
        ));
    }

    fn add_shape(&mut self, b: BoxIn, prst: &str, fill: Option<&str>, line: Option<&str>) {
        let id = self.next_id();
        let x = in_to_emu(b.x);
        let y = in_to_emu(b.y);
        let cx = in_to_emu(b.w).max(1);
        let cy = in_to_emu(b.h).max(1);
        let fill_xml = match fill {
            Some(c) => format!("<a:solidFill><a:srgbClr val=\"{c}\"/></a:solidFill>"),
            None => "<a:noFill/>".to_owned(),
        };
        let line_xml = match line {
            Some(c) => format!(
                "<a:ln w=\"12700\"><a:solidFill><a:srgbClr val=\"{c}\"/></a:solidFill></a:ln>"
            ),
            None => "<a:ln><a:noFill/></a:ln>".to_owned(),
        };
        self.shapes_xml.push_str(&format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"Shape {id}\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"{prst}\"><a:avLst/></a:prstGeom>{fill_xml}{line_xml}</p:spPr></p:sp>"
        ));
    }

    fn add_picture(&mut self, path: &str, alt: &str, b: BoxIn) {
        let Some(bytes) = self.images.get(path) else {
            self.add_text_box(
                b,
                &[(alt, 1400, false, false, self.palette.muted, false, 0)],
                "center",
                "middle",
                None,
                None,
                "rect",
            );
            return;
        };
        let Some((ext, iw, ih)) = inspect_image(bytes) else {
            self.add_text_box(
                b,
                &[(alt, 1400, false, false, self.palette.muted, false, 0)],
                "center",
                "middle",
                None,
                None,
                "rect",
            );
            return;
        };
        let scale = (b.w / f64::from(iw)).min(b.h / f64::from(ih));
        let w = f64::from(iw) * scale;
        let h = f64::from(ih) * scale;
        let x = in_to_emu(b.x + (b.w - w) / 2.0);
        let y = in_to_emu(b.y + (b.h - h) / 2.0);
        let cx = in_to_emu(w).max(1);
        let cy = in_to_emu(h).max(1);

        let img_num = self.media.len() + 1;
        let archive_path = format!("ppt/media/image{img_num}.{ext}");
        let rel_target = format!("../media/image{img_num}.{ext}");
        self.media.push((archive_path, bytes.clone()));
        self.media_exts.insert(ext.to_owned());

        let rid = format!("rId{}", self.next_rel_id);
        self.next_rel_id += 1;
        self.slide_rels
            .push((rid.clone(), format!("{REL_NS}/image"), rel_target));

        let id = self.next_id();
        self.shapes_xml.push_str(&format!(
            "<p:pic><p:nvPicPr><p:cNvPr id=\"{id}\" name=\"Picture {id}\" descr=\"{}\"/><p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></p:spPr></p:pic>",
            escape_xml(alt)
        ));
    }

    fn add_table(&mut self, b: BoxIn, rows: &[Vec<String>], header_row: bool, font_sz100: i64) {
        let cols = rows.first().map(Vec::len).unwrap_or(0);
        if cols == 0 || rows.is_empty() {
            return;
        }
        let id = self.next_id();
        let x = in_to_emu(b.x);
        let y = in_to_emu(b.y);
        let cx = in_to_emu(b.w).max(1);
        let cy = in_to_emu(b.h).max(1);
        let col_w = (cx / cols as i64).max(1);
        let row_h = (cy / rows.len() as i64).max(200_000);

        let mut tbl = String::from("<a:tbl><a:tblPr/><a:tblGrid>");
        for _ in 0..cols {
            tbl.push_str(&format!("<a:gridCol w=\"{col_w}\"/>"));
        }
        tbl.push_str("</a:tblGrid>");
        for (r_idx, row) in rows.iter().enumerate() {
            let is_h = header_row && r_idx == 0;
            let b_attr = if is_h { " b=\"1\"" } else { "" };
            let fill_xml = if is_h {
                format!(
                    "<a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill>",
                    self.palette.surface
                )
            } else {
                String::new()
            };
            tbl.push_str(&format!("<a:tr h=\"{row_h}\">"));
            for cell in row {
                let border = format!(
                    "<a:lnL w=\"9525\"><a:solidFill><a:srgbClr val=\"{l}\"/></a:solidFill></a:lnL><a:lnR w=\"9525\"><a:solidFill><a:srgbClr val=\"{l}\"/></a:solidFill></a:lnR><a:lnT w=\"9525\"><a:solidFill><a:srgbClr val=\"{l}\"/></a:solidFill></a:lnT><a:lnB w=\"9525\"><a:solidFill><a:srgbClr val=\"{l}\"/></a:solidFill></a:lnB>",
                    l = self.palette.line
                );
                tbl.push_str(&format!(
                    "<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"en-US\" sz=\"{font_sz100}\"{b_attr}><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:latin typeface=\"Arial\"/></a:rPr><a:t>{}</a:t></a:r></a:p></a:txBody><a:tcPr>{border}{fill_xml}</a:tcPr></a:tc>",
                    self.palette.text,
                    escape_xml(cell)
                ));
            }
            tbl.push_str("</a:tr>");
        }
        tbl.push_str("</a:tbl>");
        self.shapes_xml.push_str(&format!(
            "<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id=\"{id}\" name=\"Table {id}\"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp=\"1\"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></p:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/table\">{tbl}</a:graphicData></a:graphic></p:graphicFrame>"
        ));
    }

    fn add_title(&mut self, title: Option<&str>) {
        let Some(t) = title.filter(|s| !s.is_empty()) else {
            return;
        };
        let b = self.at(
            "title",
            BoxIn {
                x: MARGIN_IN,
                y: TITLE_TOP_IN,
                w: DECK_WIDTH_IN - 2.0 * MARGIN_IN,
                h: TITLE_HEIGHT_IN,
            },
        );
        self.add_text_box(
            b,
            &[(t, 2800, true, false, self.palette.text, false, 0)],
            "left",
            "middle",
            None,
            None,
            "rect",
        );
    }

    fn collect_bullets<'b>(
        bullets: &'b [Value],
        palette: DeckPalette,
        out: &mut Vec<(&'b str, i64, bool, bool, &'static str, bool, usize)>,
    ) {
        for item in bullets {
            if let Some(s) = item.as_str() {
                out.push((
                    s,
                    (BODY_PT * 100.0) as i64,
                    false,
                    false,
                    palette.text,
                    true,
                    0,
                ));
            } else if let Some(o) = item.as_object() {
                if let Some(s) = o.get("text").and_then(Value::as_str) {
                    out.push((
                        s,
                        (BODY_PT * 100.0) as i64,
                        false,
                        false,
                        palette.text,
                        true,
                        0,
                    ));
                }
                if let Some(sub) = o.get("bullets").and_then(Value::as_array) {
                    for sp in sub {
                        if let Some(ss) = sp.as_str() {
                            out.push((
                                ss,
                                ((BODY_PT - 2.0) * 100.0) as i64,
                                false,
                                false,
                                palette.muted,
                                true,
                                1,
                            ));
                        }
                    }
                }
            }
        }
    }

    fn add_column(&mut self, col: &Map<String, Value>, b: BoxIn) {
        let mut paras = Vec::new();
        if let Some(h) = col.get("heading").and_then(Value::as_str) {
            paras.push((h, 2000, true, false, self.palette.text, false, 0));
        }
        if let Some(t) = col.get("text").and_then(Value::as_str) {
            paras.push((
                t,
                (BODY_PT * 100.0) as i64,
                false,
                false,
                self.palette.text,
                false,
                0,
            ));
        }
        if let Some(bs) = col.get("bullets").and_then(Value::as_array) {
            Self::collect_bullets(bs, self.palette, &mut paras);
        }
        self.add_text_box(b, &paras, "left", "top", None, None, "rect");
    }

    fn add_element(&mut self, el: &Map<String, Value>) {
        let b = self.box_from_px(el);
        let etype = el.get("type").and_then(Value::as_str).unwrap_or("");
        match etype {
            "text" => {
                let text = el.get("text").and_then(Value::as_str).unwrap_or("");
                let sz100 = self.pt_of_px(
                    el.get("size")
                        .and_then(Value::as_f64)
                        .unwrap_or(ELEMENT_TEXT_SIZE),
                );
                let bold = el.get("bold").and_then(Value::as_bool).unwrap_or(false);
                let italic = el.get("italic").and_then(Value::as_bool).unwrap_or(false);
                let color_owned = el.get("color").and_then(Value::as_str).map(hex_clean);
                let color = color_owned.as_deref().unwrap_or(self.palette.text);
                let align = el.get("align").and_then(Value::as_str).unwrap_or("left");
                let valign = el.get("valign").and_then(Value::as_str).unwrap_or("top");
                let bullets = el.get("bullets").and_then(Value::as_bool).unwrap_or(false);
                let paras: Vec<(&str, i64, bool, bool, &str, bool, usize)> = text
                    .split('\n')
                    .map(|l| (l, sz100, bold, italic, color, bullets, 0))
                    .collect();
                self.add_text_box(b, &paras, align, valign, None, None, "rect");
            }
            "image" => {
                let path = el.get("image").and_then(Value::as_str).unwrap_or("");
                let alt = el.get("alt").and_then(Value::as_str).unwrap_or("");
                self.add_picture(path, alt, b);
            }
            "shape" => {
                let shape = el.get("shape").and_then(Value::as_str).unwrap_or("rect");
                let prst = match shape {
                    "round-rect" => "roundRect",
                    "ellipse" => "ellipse",
                    "line" => "line",
                    _ => "rect",
                };
                let fill_owned = el.get("fill").and_then(Value::as_str).map(hex_clean);
                let line_owned = el.get("line").and_then(Value::as_str).map(hex_clean);
                let line = line_owned
                    .as_deref()
                    .or_else(|| (shape == "line").then_some(self.palette.text));
                if let Some(text) = el
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let sz100 = self.pt_of_px(
                        el.get("size")
                            .and_then(Value::as_f64)
                            .unwrap_or(ELEMENT_TEXT_SIZE),
                    );
                    let bold = el.get("bold").and_then(Value::as_bool).unwrap_or(false);
                    let italic = el.get("italic").and_then(Value::as_bool).unwrap_or(false);
                    let color_owned = el.get("color").and_then(Value::as_str).map(hex_clean);
                    let color = color_owned.as_deref().unwrap_or(self.palette.text);
                    let align = el.get("align").and_then(Value::as_str).unwrap_or("center");
                    let valign = el.get("valign").and_then(Value::as_str).unwrap_or("middle");
                    let bullets = el.get("bullets").and_then(Value::as_bool).unwrap_or(false);
                    let paras: Vec<(&str, i64, bool, bool, &str, bool, usize)> = text
                        .split('\n')
                        .map(|l| (l, sz100, bold, italic, color, bullets, 0))
                        .collect();
                    self.add_text_box(b, &paras, align, valign, fill_owned.as_deref(), line, prst);
                } else {
                    self.add_shape(b, prst, fill_owned.as_deref(), line);
                }
            }
            "table" => {
                if let Some(raw_rows) = el.get("rows").and_then(Value::as_array) {
                    let rows: Vec<Vec<String>> = raw_rows
                        .iter()
                        .filter_map(|r| {
                            Some(
                                r.as_array()?
                                    .iter()
                                    .map(|c| c.as_str().unwrap_or("").to_owned())
                                    .collect(),
                            )
                        })
                        .collect();
                    let sz100 = self.pt_of_px(
                        el.get("size")
                            .and_then(Value::as_f64)
                            .unwrap_or(ELEMENT_TABLE_SIZE),
                    );
                    self.add_table(b, &rows, false, sz100);
                }
            }
            _ => {}
        }
    }

    fn render_slide(&mut self, slide: &Map<String, Value>) {
        if let Some(boxes) = slide.get("boxes").and_then(Value::as_object) {
            for (k, v) in boxes {
                if let Some(bo) = v.as_object() {
                    self.placed.insert(k.clone(), self.box_from_px(bo));
                }
            }
        }
        let inner = DECK_WIDTH_IN - 2.0 * MARGIN_IN;
        let body = BoxIn {
            x: MARGIN_IN,
            y: BODY_TOP_IN,
            w: inner,
            h: self.height_in - BODY_TOP_IN - 0.5,
        };
        let layout = slide
            .get("layout")
            .and_then(Value::as_str)
            .unwrap_or("blank");
        match layout {
            "title" | "section" => {
                let cover = layout == "title";
                let top = self.height_in * if cover { 0.34 } else { 0.4 };
                let moved = self.placed.get("title").copied();
                let offset = (ACCENT_PX + ACCENT_GAP_PX) * self.inch_per_px;
                self.add_shape(
                    BoxIn {
                        x: moved.map(|m| m.x).unwrap_or(MARGIN_IN),
                        y: moved.map(|m| m.y).unwrap_or(top - 0.2),
                        w: 0.8,
                        h: 0.06,
                    },
                    "rect",
                    Some(self.palette.accent),
                    None,
                );
                let title_box = match moved {
                    Some(m) => BoxIn {
                        x: m.x,
                        y: m.y + offset,
                        w: m.w,
                        h: (m.h - offset).max(0.2),
                    },
                    None => BoxIn {
                        x: MARGIN_IN,
                        y: top,
                        w: inner,
                        h: 1.2,
                    },
                };
                let title_text = slide.get("title").and_then(Value::as_str).unwrap_or("");
                self.add_text_box(
                    title_box,
                    &[(
                        title_text,
                        if cover { 4000 } else { 3400 },
                        true,
                        false,
                        self.palette.text,
                        false,
                        0,
                    )],
                    "left",
                    "top",
                    None,
                    None,
                    "rect",
                );
                if let Some(sub) = slide.get("subtitle").and_then(Value::as_str) {
                    let sb = self.at(
                        "subtitle",
                        BoxIn {
                            x: MARGIN_IN,
                            y: top + 1.25,
                            w: inner,
                            h: 0.9,
                        },
                    );
                    self.add_text_box(
                        sb,
                        &[(sub, 2000, false, false, self.palette.muted, false, 0)],
                        "left",
                        "top",
                        None,
                        None,
                        "rect",
                    );
                }
            }
            "bullets" => {
                self.add_title(slide.get("title").and_then(Value::as_str));
                let has_img = slide.get("image").and_then(Value::as_str).is_some();
                let half = if has_img { inner / 2.0 - 0.15 } else { inner };
                if let Some(bs) = slide.get("bullets").and_then(Value::as_array) {
                    let mut paras = Vec::new();
                    Self::collect_bullets(bs, self.palette, &mut paras);
                    let bb = self.at("bullets", BoxIn { w: half, ..body });
                    self.add_text_box(bb, &paras, "left", "top", None, None, "rect");
                }
                if let Some(img) = slide.get("image").and_then(Value::as_str) {
                    let alt = slide.get("alt").and_then(Value::as_str).unwrap_or("");
                    let ib = self.at(
                        "image",
                        BoxIn {
                            x: MARGIN_IN + half + 0.3,
                            w: half,
                            ..body
                        },
                    );
                    self.add_picture(img, alt, ib);
                }
            }
            "two-column" => {
                let has_title = slide.get("title").and_then(Value::as_str).is_some();
                self.add_title(slide.get("title").and_then(Value::as_str));
                let top = if has_title {
                    body
                } else {
                    BoxIn {
                        y: TITLE_TOP_IN,
                        h: self.height_in - TITLE_TOP_IN - 0.5,
                        ..body
                    }
                };
                let half = inner / 2.0 - 0.2;
                if let Some(left) = slide.get("left").and_then(Value::as_object) {
                    let lb = self.at("left", BoxIn { w: half, ..top });
                    self.add_column(left, lb);
                }
                if let Some(right) = slide.get("right").and_then(Value::as_object) {
                    let rb = self.at(
                        "right",
                        BoxIn {
                            x: MARGIN_IN + half + 0.4,
                            w: half,
                            ..top
                        },
                    );
                    self.add_column(right, rb);
                }
            }
            "image" => {
                let has_title = slide.get("title").and_then(Value::as_str).is_some();
                self.add_title(slide.get("title").and_then(Value::as_str));
                let top = if has_title { BODY_TOP_IN } else { TITLE_TOP_IN };
                let has_cap = slide.get("caption").and_then(Value::as_str).is_some();
                let bottom = if has_cap { 0.9 } else { 0.4 };
                if let Some(img) = slide.get("image").and_then(Value::as_str) {
                    let alt = slide.get("alt").and_then(Value::as_str).unwrap_or("");
                    let ib = self.at(
                        "image",
                        BoxIn {
                            x: MARGIN_IN,
                            y: top,
                            w: inner,
                            h: self.height_in - top - bottom,
                        },
                    );
                    self.add_picture(img, alt, ib);
                }
                if let Some(cap) = slide.get("caption").and_then(Value::as_str) {
                    let cb = self.at(
                        "caption",
                        BoxIn {
                            x: MARGIN_IN,
                            y: self.height_in - 0.8,
                            w: inner,
                            h: 0.4,
                        },
                    );
                    self.add_text_box(
                        cb,
                        &[(cap, 1200, false, false, self.palette.muted, false, 0)],
                        "center",
                        "top",
                        None,
                        None,
                        "rect",
                    );
                }
            }
            "quote" => {
                let quote = slide.get("quote").and_then(Value::as_str).unwrap_or("");
                let quoted_text = format!("\u{201c}{quote}\u{201d}");
                let qb = self.at(
                    "quote",
                    BoxIn {
                        x: MARGIN_IN + 0.4,
                        y: self.height_in * 0.25,
                        w: inner - 0.8,
                        h: self.height_in * 0.4,
                    },
                );
                self.add_text_box(
                    qb,
                    &[(&quoted_text, 3000, false, true, self.palette.text, false, 0)],
                    "center",
                    "middle",
                    None,
                    None,
                    "rect",
                );
                if let Some(attr) = slide.get("attribution").and_then(Value::as_str) {
                    let attr_text = format!("\u{2014} {attr}");
                    let ab = self.at(
                        "attribution",
                        BoxIn {
                            x: MARGIN_IN,
                            y: self.height_in * 0.68,
                            w: inner,
                            h: 0.5,
                        },
                    );
                    self.add_text_box(
                        ab,
                        &[(&attr_text, 1600, false, false, self.palette.muted, false, 0)],
                        "center",
                        "top",
                        None,
                        None,
                        "rect",
                    );
                }
            }
            "stats" => {
                self.add_title(slide.get("title").and_then(Value::as_str));
                if let Some(stats) = slide.get("stats").and_then(Value::as_array)
                    && !stats.is_empty()
                {
                    let area = self.at(
                        "stats",
                        BoxIn {
                            x: MARGIN_IN,
                            y: self.height_in * 0.4,
                            w: inner,
                            h: 1.6,
                        },
                    );
                    let width = area.w / stats.len() as f64;
                    let value_h = area.h * 0.625;
                    for (i, st) in stats.iter().enumerate() {
                        let x = area.x + i as f64 * width;
                        let val = st.get("value").and_then(Value::as_str).unwrap_or("");
                        self.add_text_box(
                            BoxIn {
                                x,
                                y: area.y,
                                w: width,
                                h: value_h,
                            },
                            &[(val, 4400, true, false, self.palette.accent, false, 0)],
                            "center",
                            "top",
                            None,
                            None,
                            "rect",
                        );
                        if let Some(lbl) = st.get("label").and_then(Value::as_str) {
                            self.add_text_box(
                                BoxIn {
                                    x,
                                    y: area.y + value_h,
                                    w: width,
                                    h: area.h - value_h,
                                },
                                &[(lbl, 1600, false, false, self.palette.muted, false, 0)],
                                "center",
                                "top",
                                None,
                                None,
                                "rect",
                            );
                        }
                    }
                }
            }
            "table" => {
                let has_title = slide.get("title").and_then(Value::as_str).is_some();
                self.add_title(slide.get("title").and_then(Value::as_str));
                if let (Some(cols), Some(rows_arr)) = (
                    slide.get("columns").and_then(Value::as_array),
                    slide.get("rows").and_then(Value::as_array),
                ) {
                    let mut all_rows: Vec<Vec<String>> = Vec::with_capacity(1 + rows_arr.len());
                    all_rows.push(
                        cols.iter()
                            .map(|c| c.as_str().unwrap_or("").to_owned())
                            .collect(),
                    );
                    for r in rows_arr {
                        if let Some(arr) = r.as_array() {
                            all_rows.push(
                                arr.iter()
                                    .map(|c| c.as_str().unwrap_or("").to_owned())
                                    .collect(),
                            );
                        }
                    }
                    let area = self.at(
                        "table",
                        BoxIn {
                            x: MARGIN_IN,
                            y: if has_title { BODY_TOP_IN } else { TITLE_TOP_IN },
                            w: inner,
                            h: self.height_in - BODY_TOP_IN - 0.5,
                        },
                    );
                    let font_sz = if rows_arr.len() > 10 { 1100 } else { 1400 };
                    self.add_table(area, &all_rows, true, font_sz);
                }
            }
            _ => {}
        }
        if let Some(els) = slide.get("elements").and_then(Value::as_array) {
            for el in els {
                if let Some(eo) = el.as_object() {
                    self.add_element(eo);
                }
            }
        }
    }
}

/// Writes a validated `slides.json` deck and its `images/*` assets as a valid OOXML `.pptx` archive.
pub(crate) fn write_pptx_deck(
    title: &str,
    deck: &Value,
    images: &HashMap<String, Vec<u8>>,
    max_bytes: usize,
) -> Result<Vec<u8>, OfficeError> {
    if deck_has_diagrams(deck) {
        return Err(OfficeError::NeedsHost);
    }
    let slides = deck
        .get("slides")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
        .ok_or(OfficeError::Invalid)?;

    let is_4_3 = deck.get("aspect").and_then(Value::as_str) == Some("4:3");
    let height_in = if is_4_3 { 7.5 } else { 5.625 };
    let slide_px_w = if is_4_3 { 960.0 } else { 1280.0 };
    let inch_per_px = DECK_WIDTH_IN / slide_px_w;
    let palette = if deck.get("theme").and_then(Value::as_str) == Some("dark") {
        DARK_PALETTE
    } else {
        LIGHT_PALETTE
    };

    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut media: Vec<(String, Vec<u8>)> = Vec::new();
    let mut media_exts: HashSet<String> = HashSet::new();
    let mut overrides: Vec<(String, String)> = Vec::new();
    let mut pres_rels: Vec<(String, String, String)> = vec![(
        "rId1".to_owned(),
        format!("{REL_NS}/slideMaster"),
        "slideMasters/slideMaster1.xml".to_owned(),
    )];
    let mut sld_id_lst = String::new();

    for (idx, slide_val) in slides.iter().enumerate() {
        let slide_obj = slide_val.as_object().ok_or(OfficeError::Invalid)?;
        let slide_num = idx + 1;
        let slide_part = format!("ppt/slides/slide{slide_num}.xml");
        let pres_rid = format!("rId{}", slide_num + 1);
        sld_id_lst.push_str(&format!(
            "<p:sldId id=\"{}\" r:id=\"{pres_rid}\"/>",
            256 + idx
        ));
        pres_rels.push((
            pres_rid,
            format!("{REL_NS}/slide"),
            format!("slides/slide{slide_num}.xml"),
        ));
        overrides.push((
            format!("/{slide_part}"),
            "application/vnd.openxmlformats-officedocument.presentationml.slide+xml".to_owned(),
        ));

        let mut builder = PptxSlideBuilder {
            palette,
            images,
            height_in,
            inch_per_px,
            placed: HashMap::new(),
            shapes_xml: String::new(),
            next_shape_id: 2,
            slide_rels: vec![(
                "rId1".to_owned(),
                format!("{REL_NS}/slideLayout"),
                "../slideLayouts/slideLayout1.xml".to_owned(),
            )],
            next_rel_id: 2,
            media: &mut media,
            media_exts: &mut media_exts,
        };
        builder.render_slide(slide_obj);

        if let Some(notes) = slide_obj
            .get("notes")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let notes_part = format!("ppt/notesSlides/notesSlide{slide_num}.xml");
            let notes_rid = format!("rId{}", builder.next_rel_id);
            builder.next_rel_id += 1;
            builder.slide_rels.push((
                notes_rid,
                format!("{REL_NS}/notesSlide"),
                format!("../notesSlides/notesSlide{slide_num}.xml"),
            ));
            overrides.push((
                format!("/{notes_part}"),
                "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"
                    .to_owned(),
            ));
            let notes_xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:notes xmlns:a=\"{A_NS}\" xmlns:r=\"{REL_NS}\" xmlns:p=\"{P_NS}\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"Notes\"/><p:cNvSpPr><a:spLocks noGrp=\"1\"/></p:cNvSpPr><p:nvPr><p:ph type=\"body\" idx=\"1\"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"en-US\"/><a:t>{}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>",
                escape_xml(notes)
            );
            let notes_rels = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/slide\" Target=\"../slides/slide{slide_num}.xml\"/></Relationships>"
            );
            parts.push((notes_part.clone(), notes_xml.into_bytes()));
            parts.push((rels_path(&notes_part), notes_rels.into_bytes()));
        }

        let slide_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld xmlns:a=\"{A_NS}\" xmlns:r=\"{REL_NS}\" xmlns:p=\"{P_NS}\"><p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:effectLst/></p:bgPr></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{}</p:spTree></p:cSld></p:sld>",
            palette.background, builder.shapes_xml
        );
        let mut srels = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\">"
        );
        for (id, rtype, target) in builder.slide_rels {
            srels.push_str(&format!(
                "<Relationship Id=\"{id}\" Type=\"{rtype}\" Target=\"{target}\"/>"
            ));
        }
        srels.push_str("</Relationships>");
        parts.push((slide_part.clone(), slide_xml.into_bytes()));
        parts.push((rels_path(&slide_part), srels.into_bytes()));
    }

    let cx = in_to_emu(DECK_WIDTH_IN);
    let cy = in_to_emu(height_in);
    let sld_sz_type = if is_4_3 { "screen4x3" } else { "screen16x9" };
    let pres_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:presentation xmlns:a=\"{A_NS}\" xmlns:r=\"{REL_NS}\" xmlns:p=\"{P_NS}\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>{sld_id_lst}</p:sldIdLst><p:sldSz cx=\"{cx}\" cy=\"{cy}\" type=\"{sld_sz_type}\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>"
    );
    let mut prels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\">"
    );
    for (id, rtype, target) in pres_rels {
        prels_xml.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{rtype}\" Target=\"{target}\"/>"
        ));
    }
    prels_xml.push_str("</Relationships>");

    let slide_master_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster xmlns:a=\"{A_NS}\" xmlns:r=\"{REL_NS}\" xmlns:p=\"{P_NS}\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst></p:sldMaster>"
    );
    let slide_master_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rId2\" Type=\"{REL_NS}/theme\" Target=\"../theme/theme1.xml\"/></Relationships>"
    );
    let slide_layout_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout xmlns:a=\"{A_NS}\" xmlns:r=\"{REL_NS}\" xmlns:p=\"{P_NS}\" type=\"blank\"><p:cSld name=\"Blank\"><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>"
    );
    let slide_layout_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>"
    );
    let theme_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"{A_NS}\" name=\"Oinas\"><a:themeElements><a:clrScheme name=\"Oinas\"><a:dk1><a:srgbClr val=\"1B1E23\"/></a:dk1><a:lt1><a:srgbClr val=\"FFFFFF\"/></a:lt1><a:dk2><a:srgbClr val=\"5D6672\"/></a:dk2><a:lt2><a:srgbClr val=\"F3F4F6\"/></a:lt2><a:accent1><a:srgbClr val=\"D9590F\"/></a:accent1><a:accent2><a:srgbClr val=\"1F6FEB\"/></a:accent2><a:accent3><a:srgbClr val=\"1A7F37\"/></a:accent3><a:accent4><a:srgbClr val=\"8250DF\"/></a:accent4><a:accent5><a:srgbClr val=\"CF222E\"/></a:accent5><a:accent6><a:srgbClr val=\"BF8700\"/></a:accent6><a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink><a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"Oinas\"><a:majorFont><a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:majorFont><a:minorFont><a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"Oinas\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"
    );

    let deck_title = deck
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(title);
    let core_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:creator>Oinas</dc:creator></cp:coreProperties>",
        escape_xml(deck_title)
    );
    let root_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/officeDocument\" Target=\"ppt/presentation.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>"
    );

    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>",
    );
    for ext in &media_exts {
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            _ => continue,
        };
        ct.push_str(&format!(
            "<Default Extension=\"{ext}\" ContentType=\"{mime}\"/>"
        ));
    }
    ct.push_str("<Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>");
    for (part_name, ctype) in overrides {
        ct.push_str(&format!(
            "<Override PartName=\"{part_name}\" ContentType=\"{ctype}\"/>"
        ));
    }
    ct.push_str("</Types>");

    parts.push(("[Content_Types].xml".to_owned(), ct.into_bytes()));
    parts.push(("_rels/.rels".to_owned(), root_rels.into_bytes()));
    parts.push(("docProps/core.xml".to_owned(), core_xml.into_bytes()));
    parts.push(("ppt/presentation.xml".to_owned(), pres_xml.into_bytes()));
    parts.push((
        "ppt/_rels/presentation.xml.rels".to_owned(),
        prels_xml.into_bytes(),
    ));
    parts.push((
        "ppt/slideMasters/slideMaster1.xml".to_owned(),
        slide_master_xml.into_bytes(),
    ));
    parts.push((
        "ppt/slideMasters/_rels/slideMaster1.xml.rels".to_owned(),
        slide_master_rels.into_bytes(),
    ));
    parts.push((
        "ppt/slideLayouts/slideLayout1.xml".to_owned(),
        slide_layout_xml.into_bytes(),
    ));
    parts.push((
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels".to_owned(),
        slide_layout_rels.into_bytes(),
    ));
    parts.push(("ppt/theme/theme1.xml".to_owned(), theme_xml.into_bytes()));
    for (p, b) in media {
        parts.push((p, b));
    }

    let refs: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    write_zip(&refs, max_bytes).map_err(map_archive_err)
}
