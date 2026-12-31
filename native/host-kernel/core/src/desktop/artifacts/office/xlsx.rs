use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::OfficeError;
use super::archive::{ArchiveError, OfficeArchive, rels_path, write_zip};
use super::xml::{XmlNode, escape_xml};
use crate::desktop::artifacts::sheet_csv::{sheet_name_from, shown_sheet_index};
use crate::desktop::artifacts::types::{MAX_DISK_FILE_BYTES, MAX_SAFE_INT, slice_utf16, utf16_len};
use crate::desktop::artifacts::validate::{
    SHEET_MAX_CELLS, SHEET_MAX_COLS, SHEET_MAX_NAME, SHEET_MAX_ROWS, SHEET_MAX_SHEETS,
    SHEET_MAX_TEXT, col_index_to_letters, col_letters_to_index, parse_a1_cell, parse_a1_range,
    parse_line_span, parse_workbook_validate,
};

const SHEET_MAX_FORMULA: usize = 8_192;
const SHEET_MAX_MERGES: usize = 2_000;
const SHEET_MAX_STYLES: usize = 1_000;
const SHEET_MAX_FONT: usize = 64;
const SHEET_MAX_NUMBER_FORMAT: usize = 100;
const SHEET_MAX_WIDTH: f64 = 2_000.0;
const SHEET_MAX_HEIGHT: f64 = 2_000.0;
const SHEET_MAX_FONT_SIZE: f64 = 200.0;
const SHEET_MAX_CHARTS: usize = 20;
const SHEET_MAX_CHART_TITLE: usize = 120;
const SHEET_MAX_CHART_SIZE: f64 = 2_000.0;
const SHEET_MAX_FILTER_VALUES: usize = 1_000;
const SHEET_MAX_FILTER_VALUE: usize = 32_767;

const DEFAULT_COLUMN_WIDTH: i64 = 92;
const DEFAULT_ROW_HEIGHT: i64 = 30;
const EXCEL_COLUMN_PX: f64 = 64.0;
const EXCEL_ROW_PX: f64 = 20.0;
const EMU_PER_PX: f64 = 9_525.0;
const CHART_WIDTH: f64 = 480.0;
const CHART_HEIGHT: f64 = 288.0;
const EXCEL_LAST_ROW: usize = 1_048_575;
const EXCEL_LAST_COL: usize = 16_383;

const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const DRAWING_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const CHART_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";

const OFFICE_LOSSES_ORDER: &[&str] = &[
    "rows",
    "columns",
    "cells",
    "sheets",
    "texts",
    "formulas",
    "merges",
    "filters",
    "charts",
    "pictures",
    "shapes",
    "comments",
    "links",
    "validations",
    "conditions",
    "tables",
    "pivots",
    "names",
    "sparklines",
    "external",
    "objects",
    "macros",
    "hidden",
    "protection",
];

const SHEET_PROTECTION_FIELDS: &[&str] = &[
    "password",
    "algorithmName",
    "hashValue",
    "saltValue",
    "spinCount",
    "sheet",
    "objects",
    "scenarios",
    "formatCells",
    "formatColumns",
    "formatRows",
    "insertColumns",
    "insertRows",
    "insertHyperlinks",
    "deleteColumns",
    "deleteRows",
    "selectLockedCells",
    "sort",
    "autoFilter",
    "pivotTables",
    "selectUnlockedCells",
];

const BOOK_PROTECTION_FIELDS: &[&str] = &[
    "lockStructure",
    "lockWindows",
    "lockRevision",
    "workbookPassword",
    "workbookPasswordCharacterSet",
    "workbookAlgorithmName",
    "workbookHashValue",
    "workbookSaltValue",
    "workbookSpinCount",
    "revisionsPassword",
    "revisionsPasswordCharacterSet",
    "revisionsAlgorithmName",
    "revisionsHashValue",
    "revisionsSaltValue",
    "revisionsSpinCount",
];

pub(crate) struct XlsxRead {
    pub(crate) book: Value,
    pub(crate) lost: Vec<(String, usize)>,
}

fn map_archive_err(e: ArchiveError) -> OfficeError {
    match e {
        ArchiveError::TooLarge => OfficeError::TooLarge,
        ArchiveError::Unsupported => OfficeError::NeedsHost,
        ArchiveError::Unsafe | ArchiveError::Invalid => OfficeError::Invalid,
    }
}

fn office_losses_ordered(counts: &HashMap<&'static str, usize>) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for &kind in OFFICE_LOSSES_ORDER {
        if let Some(&n) = counts.get(kind)
            && n > 0
        {
            out.push((kind.to_owned(), n));
        }
    }
    out
}

fn is_true_attr(val: Option<&str>) -> bool {
    matches!(val, Some("1" | "true" | "TRUE" | "True"))
}

fn is_false_attr(val: Option<&str>) -> bool {
    matches!(val, Some("0" | "false" | "FALSE" | "False"))
}

fn px_of_width(chars: f64) -> i64 {
    (chars * 7.0 + 5.0).round() as i64
}

fn width_of_px(px: f64) -> f64 {
    ((px - 5.0) / 7.0).max(0.0)
}

fn px_of_height(points: f64) -> i64 {
    ((points * 4.0) / 3.0).round() as i64
}

fn height_of_px(px: f64) -> f64 {
    (px * 3.0) / 4.0
}

fn normal_formula(formula: &str) -> String {
    format!("={}", formula.strip_prefix('=').unwrap_or(formula))
}

fn builtin_num_fmt(id: u32) -> Option<&'static str> {
    match id {
        0 => Some("General"),
        1 => Some("0"),
        2 => Some("0.00"),
        3 => Some("#,##0"),
        4 => Some("#,##0.00"),
        9 => Some("0%"),
        10 => Some("0.00%"),
        11 => Some("0.00E+00"),
        12 => Some("# ?/?"),
        13 => Some("# ??/??"),
        14 => Some("mm-dd-yy"),
        15 => Some("d-mmm-yy"),
        16 => Some("d-mmm"),
        17 => Some("mmm-yy"),
        18 => Some("h:mm AM/PM"),
        19 => Some("h:mm:ss AM/PM"),
        20 => Some("h:mm"),
        21 => Some("h:mm:ss"),
        22 => Some("m/d/yy h:mm"),
        37 => Some("#,##0 ;(#,##0)"),
        38 => Some("#,##0 ;[Red](#,##0)"),
        39 => Some("#,##0.00;(#,##0.00)"),
        40 => Some("#,##0.00;[Red](#,##0.00)"),
        45 => Some("mm:ss"),
        46 => Some("[h]:mm:ss"),
        47 => Some("mmss.0"),
        48 => Some("##0.0E+0"),
        49 => Some("@"),
        _ => None,
    }
}

fn parse_rgb_color(raw: Option<&str>) -> Option<String> {
    let val = raw?;
    if !(val.len() == 6 || val.len() == 8) || !val.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", val[val.len() - 6..].to_ascii_lowercase()))
}

fn map_border_in(style: &str) -> Option<&'static str> {
    match style {
        "thin" | "hair" => Some("thin"),
        "dotted" => Some("dotted"),
        "dashed" | "dashDot" | "dashDotDot" | "mediumDashed" | "mediumDashDot"
        | "mediumDashDotDot" | "slantDashDot" => Some("dashed"),
        "medium" => Some("medium"),
        "double" => Some("double"),
        "thick" => Some("thick"),
        _ => None,
    }
}

fn protection_from_node(node: &XmlNode, allowed: &[&str]) -> (Option<Map<String, Value>>, usize) {
    let mut map = Map::new();
    for (_, k, v) in &node.attrs {
        if !allowed.contains(&k.as_str()) {
            return (None, 1);
        }
        if v.len() > 1_000
            || !v.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'_' | b'+' | b'/' | b'=' | b'.' | b' ' | b'-')
            })
        {
            return (None, 1);
        }
        map.insert(k.clone(), Value::String(v.clone()));
    }
    (Some(map), 0)
}

fn lines_text(is_rows: bool, spans: &[(usize, usize)]) -> Vec<String> {
    let mut sorted: Vec<(usize, usize)> = spans.to_vec();
    sorted.sort_by_key(|&(a, b)| (a, b));
    let mut joined: Vec<(usize, usize)> = Vec::new();
    for (from, to) in sorted {
        if let Some(last) = joined.last_mut()
            && from <= last.1 + 1
        {
            last.1 = last.1.max(to);
            continue;
        }
        joined.push((from, to));
    }
    joined
        .into_iter()
        .map(|(from, to)| {
            let fmt = |n: usize| {
                if is_rows {
                    (n + 1).to_string()
                } else {
                    col_index_to_letters(n)
                }
            };
            if from == to {
                fmt(from)
            } else {
                format!("{}:{}", fmt(from), fmt(to))
            }
        })
        .collect()
}

fn hidden_spans(sheet: &Map<String, Value>, is_rows: bool) -> Vec<(usize, usize)> {
    let key = if is_rows {
        "hiddenRows"
    } else {
        "hiddenColumns"
    };
    let mut out = Vec::new();
    if let Some(arr) = sheet.get(key).and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str()
                && let Some(span) = parse_line_span(is_rows, s)
            {
                out.push(span);
            }
        }
    }
    out.sort_by_key(|&(a, b)| (a, b));
    out
}

fn hidden_to_end(sheet: &Map<String, Value>) -> Option<usize> {
    hidden_spans(sheet, true)
        .into_iter()
        .find(|&(_, to)| to >= SHEET_MAX_ROWS)
        .map(|(from, _)| from.min(SHEET_MAX_ROWS))
}

#[derive(Debug, Clone, Default)]
struct XlsxFont {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<String>,
    size: Option<f64>,
    name: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct XlsxBorderSide {
    style: &'static str,
    color: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct XlsxBorder {
    top: Option<XlsxBorderSide>,
    right: Option<XlsxBorderSide>,
    bottom: Option<XlsxBorderSide>,
    left: Option<XlsxBorderSide>,
}

#[derive(Debug, Clone, Default)]
struct XlsxXf {
    num_fmt_id: u32,
    font_id: usize,
    fill_id: usize,
    border_id: usize,
    align: Option<&'static str>,
    valign: Option<&'static str>,
    wrap: bool,
    unlocked: bool,
    hide_formula: bool,
}

#[derive(Default)]
struct XlsxStyles {
    num_fmts: HashMap<u32, String>,
    fonts: Vec<XlsxFont>,
    fills: Vec<Option<String>>,
    borders: Vec<XlsxBorder>,
    xfs: Vec<XlsxXf>,
}

impl XlsxStyles {
    fn parse(root: &XmlNode) -> Self {
        let mut out = Self::default();
        if let Some(nfs) = root.child("numFmts") {
            for nf in nfs.children("numFmt") {
                if let (Some(id), Some(code)) = (
                    nf.attr("numFmtId").and_then(|s| s.parse::<u32>().ok()),
                    nf.attr("formatCode"),
                ) {
                    out.num_fmts.insert(id, code.to_owned());
                }
            }
        }
        if let Some(fonts) = root.child("fonts") {
            for f in fonts.children("font") {
                let mut font = XlsxFont::default();
                if let Some(b) = f.child("b") {
                    font.bold = !is_false_attr(b.attr("val"));
                }
                if let Some(i) = f.child("i") {
                    font.italic = !is_false_attr(i.attr("val"));
                }
                if let Some(u) = f.child("u") {
                    font.underline = u.attr("val") != Some("none");
                }
                if let Some(s) = f.child("strike") {
                    font.strike = !is_false_attr(s.attr("val"));
                }
                if let Some(c) = f.child("color") {
                    font.color = parse_rgb_color(c.attr("rgb"));
                }
                if let Some(sz) = f
                    .child("sz")
                    .and_then(|n| n.attr("val"))
                    .and_then(|s| s.parse::<f64>().ok())
                    && sz.is_finite()
                    && sz > 0.0
                {
                    font.size = Some(sz);
                }
                if let Some(name) = f.child("name").and_then(|n| n.attr("val"))
                    && !name.trim().is_empty()
                {
                    font.name = Some(name.to_owned());
                }
                out.fonts.push(font);
            }
        }
        if let Some(fills) = root.child("fills") {
            for fill in fills.children("fill") {
                let color = fill
                    .child("patternFill")
                    .filter(|pf| pf.attr("patternType") == Some("solid"))
                    .and_then(|pf| pf.child("fgColor"))
                    .and_then(|fg| parse_rgb_color(fg.attr("rgb")));
                out.fills.push(color);
            }
        }
        if let Some(borders) = root.child("borders") {
            for b in borders.children("border") {
                let side_of = |name: &str| -> Option<XlsxBorderSide> {
                    let s = b.child(name)?;
                    let style = map_border_in(s.attr("style")?)?;
                    let color = s
                        .child("color")
                        .and_then(|c| parse_rgb_color(c.attr("rgb")));
                    Some(XlsxBorderSide { style, color })
                };
                out.borders.push(XlsxBorder {
                    top: side_of("top"),
                    right: side_of("right"),
                    bottom: side_of("bottom"),
                    left: side_of("left"),
                });
            }
        }
        if let Some(xfs) = root.child("cellXfs") {
            for xf in xfs.children("xf") {
                let num_fmt_id = xf
                    .attr("numFmtId")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let font_id = xf
                    .attr("fontId")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let fill_id = xf
                    .attr("fillId")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let border_id = xf
                    .attr("borderId")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let (align, valign, wrap) = if let Some(al) = xf.child("alignment") {
                    let h = match al.attr("horizontal") {
                        Some("left") => Some("left"),
                        Some("right") => Some("right"),
                        Some("center" | "centerContinuous") => Some("center"),
                        _ => None,
                    };
                    let v = match al.attr("vertical") {
                        Some("top") => Some("top"),
                        Some("center") => Some("middle"),
                        _ => None,
                    };
                    (h, v, is_true_attr(al.attr("wrapText")))
                } else {
                    (None, None, false)
                };
                let (unlocked, hide_formula) = if let Some(pr) = xf.child("protection") {
                    (
                        is_false_attr(pr.attr("locked")),
                        is_true_attr(pr.attr("hidden")),
                    )
                } else {
                    (false, false)
                };
                out.xfs.push(XlsxXf {
                    num_fmt_id,
                    font_id,
                    fill_id,
                    border_id,
                    align,
                    valign,
                    wrap,
                    unlocked,
                    hide_formula,
                });
            }
        }
        out
    }

    fn style_for(&self, xf_idx: usize, guarded: bool) -> Map<String, Value> {
        let mut style = Map::new();
        let Some(xf) = self.xfs.get(xf_idx) else {
            return style;
        };
        if let Some(font) = self.fonts.get(xf.font_id) {
            if font.bold {
                style.insert("bold".into(), json!(true));
            }
            if font.italic {
                style.insert("italic".into(), json!(true));
            }
            if font.underline {
                style.insert("underline".into(), json!(true));
            }
            if font.strike {
                style.insert("strike".into(), json!(true));
            }
            if let Some(ref c) = font.color
                && c != "#000000"
            {
                style.insert("color".into(), json!(c));
            }
            if let Some(sz) = font.size
                && (sz - 11.0).abs() > f64::EPSILON
                && sz >= 1.0
                && sz <= SHEET_MAX_FONT_SIZE
            {
                style.insert("size".into(), json!(sz));
            }
            if let Some(ref name) = font.name
                && name != "Calibri"
                && utf16_len(name) <= SHEET_MAX_FONT
            {
                style.insert("font".into(), json!(name));
            }
        }
        if let Some(Some(fill)) = self.fills.get(xf.fill_id) {
            style.insert("fill".into(), json!(fill));
        }
        if let Some(al) = xf.align {
            style.insert("align".into(), json!(al));
        }
        if let Some(val) = xf.valign {
            style.insert("valign".into(), json!(val));
        }
        if xf.wrap {
            style.insert("wrap".into(), json!(true));
        }
        let fmt_str = self
            .num_fmts
            .get(&xf.num_fmt_id)
            .map(String::as_str)
            .or_else(|| builtin_num_fmt(xf.num_fmt_id));
        if let Some(fmt) = fmt_str
            && fmt != "General"
            && !fmt.is_empty()
            && utf16_len(fmt) <= SHEET_MAX_NUMBER_FORMAT
        {
            style.insert("format".into(), json!(fmt));
        }
        if let Some(b) = self.borders.get(xf.border_id) {
            let mut bmap = Map::new();
            for (side_name, side_opt) in [
                ("top", &b.top),
                ("right", &b.right),
                ("bottom", &b.bottom),
                ("left", &b.left),
            ] {
                if let Some(side) = side_opt {
                    let mut sm = Map::new();
                    sm.insert("style".into(), json!(side.style));
                    if let Some(ref c) = side.color {
                        sm.insert("color".into(), json!(c));
                    }
                    bmap.insert(side_name.to_owned(), Value::Object(sm));
                }
            }
            if !bmap.is_empty() {
                style.insert("border".into(), Value::Object(bmap));
            }
        }
        if guarded {
            if xf.unlocked {
                style.insert("unlocked".into(), json!(true));
            }
            if xf.hide_formula {
                style.insert("hideFormula".into(), json!(true));
            }
        }
        style
    }

    fn opens_protection(&self, xf_idx: usize) -> bool {
        self.xfs
            .get(xf_idx)
            .is_some_and(|xf| xf.unlocked || xf.hide_formula)
    }

    fn is_date_style(&self, xf_idx: usize) -> bool {
        let Some(xf) = self.xfs.get(xf_idx) else {
            return false;
        };
        if matches!(xf.num_fmt_id, 14..=22 | 45..=47) {
            return true;
        }
        self.num_fmts
            .get(&xf.num_fmt_id)
            .is_some_and(|code| is_date_format_code(code))
    }
}

fn is_date_format_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut i = 0usize;
    let mut in_quotes = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                in_quotes = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quotes = true;
            i += 1;
            continue;
        }
        if b == b'\\' || b == b'_' || b == b'*' {
            i += 2;
            continue;
        }
        if b == b'[' {
            let start = i + 1;
            if let Some(rel_end) = code[start..].find(']') {
                let inside = &code[start..start + rel_end];
                if !inside.is_empty()
                    && inside
                        .bytes()
                        .all(|c| matches!(c.to_ascii_lowercase(), b'h' | b'm' | b's'))
                {
                    return true;
                }
                i = start + rel_end + 1;
                continue;
            }
        }
        if matches!(b.to_ascii_lowercase(), b'y' | b'm' | b'd' | b'h' | b's') {
            return true;
        }
        i += 1;
    }
    false
}

fn parse_shared_strings(root: &XmlNode) -> Vec<String> {
    let mut out = Vec::new();
    for si in root.children("si") {
        let mut s = String::new();
        for c in &si.children {
            if c.name == "t" {
                s.push_str(&c.text);
            } else if c.name == "r" {
                for rc in &c.children {
                    if rc.name == "t" {
                        s.push_str(&rc.text);
                    }
                }
            }
        }
        out.push(s);
    }
    out
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

fn parse_iso_date_to_excel_serial(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let sep_idx = trimmed.find(['T', 't', ' ']);
    let (date_part, time_part) = match sep_idx {
        Some(idx) => (&trimmed[..idx], Some(trimmed[idx + 1..].trim())),
        None => (trimmed, None),
    };
    let mut parts = date_part.split('-');
    let y_str = parts.next()?;
    let m_str = parts.next()?;
    let d_str = parts.next()?;
    if parts.next().is_some()
        || y_str.len() != 4
        || m_str.len() != 2
        || d_str.len() != 2
        || !y_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || !d_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = y_str.parse().ok()?;
    let m: i64 = m_str.parse().ok()?;
    let d: i64 = d_str.parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    // Howard Hinnant days-from-civil (UTC midnight relative to 1970-01-01).
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = (y_adj - era * 400) as u64;
    let mp = (if m > 2 { m - 3 } else { m + 9 }) as u64;
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_unix = era * 146_097 + (doe as i64) - 719_468;
    // 1899-12-30 is -25569 days before 1970-01-01.
    let mut serial = (days_since_unix + 25_569) as f64;

    if let Some(time_raw) = time_part
        && !time_raw.is_empty()
    {
        let (time_core, offset_secs): (&str, f64) = if let Some(stripped) = time_raw
            .strip_suffix('Z')
            .or_else(|| time_raw.strip_suffix('z'))
        {
            (stripped, 0.0)
        } else if let Some(tz_idx) = time_raw.rfind(['+', '-']) {
            let sign = if time_raw.as_bytes()[tz_idx] == b'-' {
                -1.0
            } else {
                1.0
            };
            let tz = &time_raw[tz_idx + 1..];
            let (tz_h, tz_m) = if let Some((h, m)) = tz.split_once(':') {
                if h.len() != 2 || m.len() != 2 {
                    return None;
                }
                (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)
            } else if tz.len() == 4 {
                (tz[..2].parse::<u32>().ok()?, tz[2..].parse::<u32>().ok()?)
            } else if tz.len() == 2 {
                (tz.parse::<u32>().ok()?, 0u32)
            } else {
                return None;
            };
            if tz_h > 23 || tz_m > 59 {
                return None;
            }
            (
                &time_raw[..tz_idx],
                sign * (f64::from(tz_h) * 3600.0 + f64::from(tz_m) * 60.0),
            )
        } else {
            (time_raw, 0.0)
        };

        let mut tparts = time_core.split(':');
        let hh: u32 = tparts.next()?.parse().ok()?;
        let mm: u32 = tparts.next()?.parse().ok()?;
        let ss: f64 = match tparts.next() {
            Some(s) => s.parse().ok()?,
            None => 0.0,
        };
        if tparts.next().is_some()
            || hh > 23
            || mm > 59
            || !ss.is_finite()
            || !(0.0..60.0).contains(&ss)
        {
            return None;
        }
        let secs = f64::from(hh) * 3600.0 + f64::from(mm) * 60.0 + ss - offset_secs;
        serial += secs / 86_400.0;
    }
    serial.is_finite().then_some(serial)
}

fn is_formula_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

fn parse_col_ref(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() > 3 || !s.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let upper = s.to_ascii_uppercase();
    let idx = col_letters_to_index(&upper)?;
    (idx <= EXCEL_LAST_COL).then_some(idx)
}

fn parse_row_ref(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() > 7 || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = s.parse::<usize>().ok()?;
    (1..=EXCEL_LAST_ROW + 1).contains(&row).then_some(row - 1)
}

fn format_shifted_cell(
    col_abs: bool,
    col: usize,
    row_abs: bool,
    row: usize,
    dr: isize,
    dc: isize,
) -> String {
    let next_col = if col_abs {
        col as isize
    } else {
        col as isize + dc
    };
    let next_row = if row_abs {
        row as isize
    } else {
        row as isize + dr
    };
    if next_col < 0
        || next_col > EXCEL_LAST_COL as isize
        || next_row < 0
        || next_row > EXCEL_LAST_ROW as isize
    {
        return "#REF!".to_owned();
    }
    let mut out = String::new();
    if col_abs {
        out.push('$');
    }
    out.push_str(&col_index_to_letters(next_col as usize));
    if row_abs {
        out.push('$');
    }
    out.push_str(&(next_row as usize + 1).to_string());
    out
}

fn is_sheet_prefix_after(bytes: &[u8], pos: usize) -> bool {
    if pos >= bytes.len() {
        return false;
    }
    if bytes[pos] == b'!' {
        return true;
    }
    if bytes[pos] == b':' {
        let mut j = pos + 1;
        while j < bytes.len() && is_formula_ident_byte(bytes[j]) {
            j += 1;
        }
        return j < bytes.len() && bytes[j] == b'!';
    }
    false
}

fn shift_shared_formula(formula: &str, dr: isize, dc: isize) -> String {
    if dr == 0 && dc == 0 {
        return formula.to_owned();
    }
    let bytes = formula.as_bytes();
    let mut out = String::with_capacity(formula.len() + 8);
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < bytes.len() && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if bytes[i] == b'\'' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < bytes.len() && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if bytes[i] == b'[' {
            let start = i;
            let mut depth = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'[' {
                    depth += 1;
                } else if bytes[i] == b']' {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if bytes[i] == b'#' {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'/' | b'!' | b'?' | b'_'))
            {
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }

        let prev_is_ident = i > 0 && is_formula_ident_byte(bytes[i - 1]);

        if !prev_is_ident && (bytes[i] == b'$' || bytes[i].is_ascii_alphabetic()) {
            let mut j = i;
            let col_abs = if bytes[j] == b'$' {
                j += 1;
                true
            } else {
                false
            };
            let col_start = j;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            let col_end = j;
            if let Some(col_idx) = parse_col_ref(&formula[col_start..col_end]) {
                let mut k = col_end;
                let row_abs = if k < bytes.len() && bytes[k] == b'$' {
                    k += 1;
                    true
                } else {
                    false
                };
                let row_start = k;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                let row_end = k;
                if row_end > row_start
                    && let Some(row_idx) = parse_row_ref(&formula[row_start..row_end])
                {
                    let next_b = bytes.get(row_end).copied();
                    let blocked = next_b
                        .is_some_and(|b| is_formula_ident_byte(b) || b == b'(' || b == b'[')
                        || is_sheet_prefix_after(bytes, row_end);
                    if !blocked {
                        out.push_str(&format_shifted_cell(
                            col_abs, col_idx, row_abs, row_idx, dr, dc,
                        ));
                        i = row_end;
                        continue;
                    }
                } else if !row_abs
                    && col_end < bytes.len()
                    && bytes[col_end] == b':'
                    && !is_sheet_prefix_after(bytes, col_end)
                {
                    let mut m = col_end + 1;
                    let col2_abs = if m < bytes.len() && bytes[m] == b'$' {
                        m += 1;
                        true
                    } else {
                        false
                    };
                    let c2_start = m;
                    while m < bytes.len() && bytes[m].is_ascii_alphabetic() {
                        m += 1;
                    }
                    let c2_end = m;
                    if let Some(col2_idx) = parse_col_ref(&formula[c2_start..c2_end]) {
                        let next_b = bytes.get(c2_end).copied();
                        let blocked = next_b.is_some_and(|b| {
                            is_formula_ident_byte(b)
                                || b == b'('
                                || b == b'['
                                || b == b'!'
                                || b == b'$'
                        });
                        if !blocked {
                            let nc1 = if col_abs {
                                col_idx as isize
                            } else {
                                col_idx as isize + dc
                            };
                            let nc2 = if col2_abs {
                                col2_idx as isize
                            } else {
                                col2_idx as isize + dc
                            };
                            if nc1 < 0
                                || nc1 > EXCEL_LAST_COL as isize
                                || nc2 < 0
                                || nc2 > EXCEL_LAST_COL as isize
                            {
                                out.push_str("#REF!");
                            } else {
                                if col_abs {
                                    out.push('$');
                                }
                                out.push_str(&col_index_to_letters(nc1 as usize));
                                out.push(':');
                                if col2_abs {
                                    out.push('$');
                                }
                                out.push_str(&col_index_to_letters(nc2 as usize));
                            }
                            i = c2_end;
                            continue;
                        }
                    }
                }
            }
        }

        if !prev_is_ident && (bytes[i] == b'$' || bytes[i].is_ascii_digit()) {
            let mut j = i;
            let r1_abs = if bytes[j] == b'$' {
                j += 1;
                true
            } else {
                false
            };
            let r1_start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > r1_start
                && j < bytes.len()
                && bytes[j] == b':'
                && let Some(r1_idx) = parse_row_ref(&formula[r1_start..j])
            {
                let mut m = j + 1;
                let r2_abs = if m < bytes.len() && bytes[m] == b'$' {
                    m += 1;
                    true
                } else {
                    false
                };
                let r2_start = m;
                while m < bytes.len() && bytes[m].is_ascii_digit() {
                    m += 1;
                }
                if m > r2_start
                    && let Some(r2_idx) = parse_row_ref(&formula[r2_start..m])
                {
                    let next_b = bytes.get(m).copied();
                    let blocked = next_b.is_some_and(|b| {
                        is_formula_ident_byte(b) || b == b'!' || b == b'(' || b == b'['
                    });
                    if !blocked {
                        let nr1 = if r1_abs {
                            r1_idx as isize
                        } else {
                            r1_idx as isize + dr
                        };
                        let nr2 = if r2_abs {
                            r2_idx as isize
                        } else {
                            r2_idx as isize + dr
                        };
                        if nr1 < 0
                            || nr1 > EXCEL_LAST_ROW as isize
                            || nr2 < 0
                            || nr2 > EXCEL_LAST_ROW as isize
                        {
                            out.push_str("#REF!");
                        } else {
                            if r1_abs {
                                out.push('$');
                            }
                            out.push_str(&(nr1 as usize + 1).to_string());
                            out.push(':');
                            if r2_abs {
                                out.push('$');
                            }
                            out.push_str(&(nr2 as usize + 1).to_string());
                        }
                        i = m;
                        continue;
                    }
                }
            }
        }

        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn json_number_from_f64(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE_INT as f64 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

fn range_name(r1: usize, c1: usize, r2: usize, c2: usize) -> String {
    let from = format!("{}{}", col_index_to_letters(c1), r1 + 1);
    if r1 == r2 && c1 == c2 {
        from
    } else {
        format!("{from}:{}{}", col_index_to_letters(c2), r2 + 1)
    }
}

fn parse_auto_filter(node: &XmlNode) -> (Option<Value>, usize) {
    let Some(ref_str) = node.attr("ref") else {
        return (None, 0);
    };
    let Some((r1, c1, r2, c2)) = parse_a1_range(ref_str) else {
        return (None, 0);
    };
    if r2 >= SHEET_MAX_ROWS || c2 >= SHEET_MAX_COLS {
        return (None, 0);
    }
    let mut columns = Map::new();
    let mut lost_columns = 0usize;

    for col_node in node.children("filterColumn") {
        if col_node.children.is_empty() {
            continue;
        }
        let Some(offset) = col_node.attr("colId").and_then(|s| s.parse::<usize>().ok()) else {
            lost_columns += 1;
            continue;
        };
        if c1 + offset > c2 {
            lost_columns += 1;
            continue;
        }
        let letters = col_index_to_letters(c1 + offset);
        let filters = col_node.child("filters");
        let custom = col_node.child("customFilters");
        if let Some(fl) = filters
            && col_node.children.len() == 1
        {
            if fl.children.iter().any(|c| c.name != "filter") {
                lost_columns += 1;
                continue;
            }
            let items: Vec<&XmlNode> = fl.children("filter").collect();
            if items.len() > SHEET_MAX_FILTER_VALUES {
                lost_columns += 1;
                continue;
            }
            let values: Vec<String> = items
                .iter()
                .map(|f| f.attr("val").unwrap_or("").to_owned())
                .collect();
            if values.iter().any(|v| utf16_len(v) > SHEET_MAX_FILTER_VALUE) {
                lost_columns += 1;
                continue;
            }
            let blank = is_true_attr(fl.attr("blank"));
            let mut col_obj = Map::new();
            col_obj.insert("values".into(), json!(values));
            if blank {
                col_obj.insert("blank".into(), json!(true));
            }
            columns.insert(letters, Value::Object(col_obj));
        } else if let Some(cf) = custom
            && col_node.children.len() == 1
        {
            if cf.children.iter().any(|c| c.name != "customFilter") {
                lost_columns += 1;
                continue;
            }
            let items: Vec<&XmlNode> = cf.children("customFilter").collect();
            if items.is_empty() || items.len() > 2 {
                lost_columns += 1;
                continue;
            }
            let mut rules = Vec::with_capacity(items.len());
            let mut valid = true;
            for f in items {
                let op = match f.attr("operator").unwrap_or("equal") {
                    "equal" => "=",
                    "notEqual" => "!=",
                    "greaterThan" => ">",
                    "greaterThanOrEqual" => ">=",
                    "lessThan" => "<",
                    "lessThanOrEqual" => "<=",
                    _ => {
                        valid = false;
                        break;
                    }
                };
                let raw = f.attr("val").unwrap_or("");
                if utf16_len(raw) > SHEET_MAX_FILTER_VALUE {
                    valid = false;
                    break;
                }
                let val_json = if !raw.trim().is_empty()
                    && let Ok(n) = raw.trim().parse::<f64>()
                    && n.is_finite()
                {
                    json_number_from_f64(n)
                } else {
                    Value::String(raw.to_owned())
                };
                rules.push(json!({ "op": op, "value": val_json }));
            }
            if !valid {
                lost_columns += 1;
                continue;
            }
            let mut col_obj = Map::new();
            col_obj.insert("rules".into(), Value::Array(rules));
            if is_true_attr(cf.attr("and")) {
                col_obj.insert("and".into(), json!(true));
            }
            columns.insert(letters, Value::Object(col_obj));
        } else {
            lost_columns += 1;
        }
    }

    let mut out = Map::new();
    out.insert("range".into(), json!(range_name(r1, c1, r2, c2)));
    if !columns.is_empty() {
        out.insert("columns".into(), Value::Object(columns));
    }
    (Some(Value::Object(out)), lost_columns)
}

fn parse_chart_ref(formula: &str) -> Option<(String, (usize, usize, usize, usize))> {
    let trimmed = formula.trim();
    let bang = trimmed.rfind('!')?;
    let left = &trimmed[..bang];
    let right = &trimmed[bang + 1..];
    let sheet_name = if left.starts_with('\'') && left.ends_with('\'') && left.len() >= 2 {
        left[1..left.len() - 1].replace("''", "'")
    } else if !left.is_empty() && !left.contains('\'') {
        left.to_owned()
    } else {
        return None;
    };
    let cleaned = right.replace('$', "");
    let range = parse_a1_range(&cleaned)?;
    Some((sheet_name, range))
}

fn chart_parts_ranges(
    data: (usize, usize, usize, usize),
    by_rows: bool,
) -> Option<(
    (usize, usize, usize, usize),
    Vec<((usize, usize), (usize, usize, usize, usize))>,
)> {
    let (r1, c1, r2, c2) = data;
    if r1 == r2 || c1 == c2 {
        return None;
    }
    if by_rows {
        let cats = (r1, c1 + 1, r1, c2);
        let series = (0..(r2 - r1))
            .map(|i| ((r1 + 1 + i, c1), (r1 + 1 + i, c1 + 1, r1 + 1 + i, c2)))
            .collect();
        Some((cats, series))
    } else {
        let cats = (r1 + 1, c1, r2, c1);
        let series = (0..(c2 - c1))
            .map(|i| ((r1, c1 + 1 + i), (r1 + 1, c1 + 1 + i, r2, c1 + 1 + i)))
            .collect();
        Some((cats, series))
    }
}

fn parse_chart_node(root: &XmlNode, sheet_name: &str) -> Option<Map<String, Value>> {
    let chart = root.child("chart")?;
    let plot_area = chart.child("plotArea")?;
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
        )
    })?;
    let mut chart_type = match plot.name.as_str() {
        "barChart" | "bar3DChart" => "column",
        "lineChart" | "line3DChart" => "line",
        "areaChart" | "area3DChart" => "area",
        "pieChart" | "pie3DChart" | "doughnutChart" => "pie",
        _ => return None,
    };
    if chart_type == "column" && plot.child("barDir").and_then(|n| n.attr("val")) == Some("bar") {
        chart_type = "bar";
    }
    let mut ser_refs = Vec::new();
    for ser in plot.children("ser") {
        let name_ref = ser
            .child("tx")
            .and_then(|n| n.find("f"))
            .and_then(|f| parse_chart_ref(&f.text));
        let cat_ref = ser
            .child("cat")
            .and_then(|n| n.find("f"))
            .and_then(|f| parse_chart_ref(&f.text));
        let val_ref = ser
            .child("val")
            .and_then(|n| n.find("f"))
            .and_then(|f| parse_chart_ref(&f.text))?;
        if val_ref.0 != sheet_name {
            return None;
        }
        if name_ref.as_ref().is_some_and(|r| r.0 != sheet_name)
            || cat_ref.as_ref().is_some_and(|r| r.0 != sheet_name)
        {
            return None;
        }
        ser_refs.push((name_ref.map(|r| r.1), cat_ref.map(|r| r.1), val_ref.1));
    }
    if ser_refs.is_empty() {
        return None;
    }
    let first_val = ser_refs[0].2;
    let last_val = ser_refs[ser_refs.len() - 1].2;

    let try_layout = |by_rows: bool| -> Option<(Map<String, Value>, usize)> {
        if first_val.0 == 0 || first_val.1 == 0 {
            return None;
        }
        let data = (
            first_val.0 - 1,
            first_val.1 - 1,
            if by_rows { last_val.2 } else { first_val.2 },
            if by_rows { first_val.3 } else { last_val.3 },
        );
        if data.2 >= SHEET_MAX_ROWS || data.3 >= SHEET_MAX_COLS {
            return None;
        }
        let (cats, parts_series) = chart_parts_ranges(data, by_rows)?;
        if parts_series.len() < ser_refs.len()
            || (chart_type != "pie" && parts_series.len() != ser_refs.len())
        {
            return None;
        }
        for (i, (name_r, cat_r, val_r)) in ser_refs.iter().enumerate() {
            let (exp_name, exp_val) = parts_series[i];
            if *val_r != exp_val {
                return None;
            }
            if let Some(nr) = name_r
                && *nr != (exp_name.0, exp_name.1, exp_name.0, exp_name.1)
            {
                return None;
            }
            if let Some(cr) = cat_r
                && *cr != cats
            {
                return None;
            }
        }
        let mut out = Map::new();
        out.insert("type".into(), json!(chart_type));
        out.insert(
            "data".into(),
            json!(range_name(data.0, data.1, data.2, data.3)),
        );
        if by_rows {
            out.insert("by".into(), json!("rows"));
        }
        Some((out, parts_series.len()))
    };

    let (mut out, series_count) = try_layout(false).or_else(|| try_layout(true))?;
    if let Some(title_node) = chart.child("title") {
        let mut ts = Vec::new();
        title_node.find_all("t", &mut ts);
        let raw_title: String = ts.into_iter().map(|t| t.text.as_str()).collect();
        let trimmed = raw_title.trim();
        if !trimmed.is_empty() {
            let clipped = slice_utf16(trimmed, SHEET_MAX_CHART_TITLE);
            if !clipped.is_empty() {
                out.insert("title".into(), json!(clipped));
            }
        }
    }
    let has_legend = chart.child("legend").is_some();
    let default_legend = chart_type == "pie" || series_count > 1;
    if has_legend != default_legend {
        out.insert("legend".into(), json!(has_legend));
    }
    if is_false_attr(chart.child("plotVisOnly").and_then(|n| n.attr("val"))) {
        out.insert("hiddenCells".into(), json!(true));
    }
    Some(out)
}

fn column_px(sheet: &Map<String, Value>, col: usize) -> f64 {
    sheet
        .get("columns")
        .and_then(Value::as_object)
        .and_then(|m| m.get(&col_index_to_letters(col)))
        .and_then(Value::as_f64)
        .unwrap_or(EXCEL_COLUMN_PX)
}

fn row_px(sheet: &Map<String, Value>, row: usize) -> f64 {
    sheet
        .get("rows")
        .and_then(Value::as_object)
        .and_then(|m| m.get(&(row + 1).to_string()))
        .and_then(Value::as_f64)
        .unwrap_or(EXCEL_ROW_PX)
}

fn parse_marker(node: Option<&XmlNode>) -> Option<(usize, f64, usize, f64)> {
    let n = node?;
    let col = n.child("col")?.text.trim().parse::<usize>().ok()?;
    let col_off = n.child("colOff")?.text.trim().parse::<f64>().ok()?;
    let row = n.child("row")?.text.trim().parse::<usize>().ok()?;
    let row_off = n.child("rowOff")?.text.trim().parse::<f64>().ok()?;
    if col_off.is_finite() && row_off.is_finite() {
        Some((col, col_off, row, row_off))
    } else {
        None
    }
}

fn anchor_size_px(
    anchor: &XmlNode,
    from: (usize, f64, usize, f64),
    sheet: &Map<String, Value>,
) -> Option<(i64, i64)> {
    let (w, h) = if anchor.name == "oneCellAnchor" {
        let ext = anchor.child("ext")?;
        let cx = ext.attr("cx")?.parse::<f64>().ok()?;
        let cy = ext.attr("cy")?.parse::<f64>().ok()?;
        (cx / EMU_PER_PX, cy / EMU_PER_PX)
    } else {
        let to = parse_marker(anchor.child("to"))?;
        let mut width = (to.1 - from.1) / EMU_PER_PX;
        let max_c = from.0.saturating_add(10_000);
        for c in from.0..to.0.min(max_c) {
            width += column_px(sheet, c);
        }
        let mut height = (to.3 - from.3) / EMU_PER_PX;
        let max_r = from.2.saturating_add(10_000);
        for r in from.2..to.2.min(max_r) {
            height += row_px(sheet, r);
        }
        (width, height)
    };
    if !w.is_finite() || !h.is_finite() {
        return None;
    }
    let clamp = |v: f64| v.clamp(120.0, SHEET_MAX_CHART_SIZE).round() as i64;
    Some((clamp(w), clamp(h)))
}

fn read_sheet_charts(
    archive: &OfficeArchive,
    sheet_part: &str,
    sheet_root: &XmlNode,
    sheet_name: &str,
    sheet_obj: &Map<String, Value>,
) -> Vec<Value> {
    let Ok(rels) = archive.relations(sheet_part) else {
        return Vec::new();
    };
    let mut charts = Vec::new();
    for drawing in sheet_root.children("drawing") {
        let Some(rid) = drawing
            .attr_prefixed("r", "id")
            .or_else(|| drawing.attr("id"))
        else {
            continue;
        };
        let Some(rel) = rels.get(rid).filter(|r| !r.external) else {
            continue;
        };
        let Ok(Some(ws_dr)) = archive.read_xml(&rel.target) else {
            continue;
        };
        let Ok(draw_rels) = archive.relations(&rel.target) else {
            continue;
        };
        for anchor in &ws_dr.children {
            if anchor.name != "twoCellAnchor" && anchor.name != "oneCellAnchor" {
                continue;
            }
            let Some(gd) = anchor.find("graphicData") else {
                continue;
            };
            let Some(chart_ref) = gd.children.iter().find(|c| c.name == "chart") else {
                continue;
            };
            let Some(from) = parse_marker(anchor.child("from")) else {
                continue;
            };
            let Some(cid) = chart_ref
                .attr_prefixed("r", "id")
                .or_else(|| chart_ref.attr("id"))
            else {
                continue;
            };
            let Some(crel) = draw_rels.get(cid).filter(|r| !r.external) else {
                continue;
            };
            let Ok(Some(chart_root)) = archive.read_xml(&crel.target) else {
                continue;
            };
            let Some((w, h)) = anchor_size_px(anchor, from, sheet_obj) else {
                continue;
            };
            if charts.len() >= SHEET_MAX_CHARTS
                || from.2 >= SHEET_MAX_ROWS
                || from.0 >= SHEET_MAX_COLS
            {
                continue;
            }
            let Some(mut chart_obj) = parse_chart_node(&chart_root, sheet_name) else {
                continue;
            };
            chart_obj.insert(
                "at".into(),
                json!(format!("{}{}", col_index_to_letters(from.0), from.2 + 1)),
            );
            if (w as f64 - CHART_WIDTH).abs() > f64::EPSILON {
                chart_obj.insert("width".into(), json!(w));
            }
            if (h as f64 - CHART_HEIGHT).abs() > f64::EPSILON {
                chart_obj.insert("height".into(), json!(h));
            }
            let candidate = Value::Object(chart_obj);
            let test_book = json!({
                "sheets": [{
                    "name": "Sheet1",
                    "cells": {},
                    "charts": [candidate.clone()],
                }]
            });
            if parse_workbook_validate(&test_book.to_string()).is_ok() {
                charts.push(candidate);
            }
        }
    }
    charts
}

fn is_comments_xml_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".xml") else {
        return false;
    };
    stem.trim_end_matches(|c: char| c.is_ascii_digit())
        .ends_with("comments")
}

fn is_chart_xml_file(file: &str) -> bool {
    file.strip_prefix("chart")
        .and_then(|s| s.strip_suffix(".xml"))
        .is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()))
}

fn count_nodes_ignoring_fallback(node: &XmlNode, pred: &dyn Fn(&XmlNode) -> bool) -> usize {
    if node.prefix.as_deref() == Some("mc") && node.name == "Fallback" {
        return 0;
    }
    let mut n = usize::from(pred(node));
    for c in &node.children {
        n += count_nodes_ignoring_fallback(c, pred);
    }
    n
}

fn compute_xlsx_part_losses(
    archive: &OfficeArchive,
    kept_charts: usize,
) -> Result<HashMap<&'static str, usize>, OfficeError> {
    let mut lost: HashMap<&'static str, usize> = HashMap::new();
    let mut add = |kind: &'static str, n: usize| {
        if n > 0 {
            *lost.entry(kind).or_insert(0) += n;
        }
    };

    if let Some(wb) = archive
        .read_xml("xl/workbook.xml")
        .map_err(map_archive_err)?
    {
        let mut names = 0usize;
        if let Some(dn_list) = wb.child("definedNames") {
            for dn in dn_list.children("definedName") {
                let name = dn.attr("name").unwrap_or("");
                let hidden = is_true_attr(dn.attr("hidden"));
                let refers = dn.text.trim();
                if !name.to_ascii_lowercase().starts_with("_xlnm.")
                    && !hidden
                    && !refers.is_empty()
                    && !refers.contains("#REF!")
                {
                    names += 1;
                }
            }
        }
        add("names", names);
    }

    let mut total_charts = 0usize;
    let mut mixed_charts = 0usize;
    let mut threads = 0usize;

    let paths: Vec<String> = archive.paths().map(ToOwned::to_owned).collect();
    for path in paths {
        if !path.starts_with("xl/") {
            continue;
        }
        let rest = &path[3..];
        let (folder, file) = match rest.rfind('/') {
            Some(idx) => (&rest[..idx], &rest[idx + 1..]),
            None => (rest, ""),
        };
        if path == "xl/vbaProject.bin" || folder == "macrosheets" {
            add("macros", 1);
        } else if matches!(folder, "embeddings" | "ctrlProps" | "slicers" | "timelines")
            || (folder == "activeX" && file.ends_with(".xml"))
        {
            add("objects", 1);
        } else if folder == "model" {
            add("external", 1);
        }

        if !file.ends_with(".xml") && !folder.ends_with(".xml") {
            continue;
        }

        if folder == "worksheets" {
            let Some(ws) = archive.read_xml(&path).map_err(map_archive_err)? else {
                continue;
            };
            let mut array_formulas = 0usize;
            let mut links = 0usize;
            let mut validations = 0usize;
            let mut sparklines = 0usize;
            let mut cf_total = 0usize;
            let mut cf_x14 = 0usize;

            let mut all_f = Vec::new();
            ws.find_all("f", &mut all_f);
            for f in all_f {
                if matches!(f.attr("t"), Some("array" | "dataTable")) {
                    array_formulas += 1;
                }
            }
            let mut buf = Vec::new();
            ws.find_all("hyperlink", &mut buf);
            links += buf.len();
            buf.clear();
            ws.find_all("dataValidation", &mut buf);
            validations += buf.len();
            buf.clear();
            ws.find_all("sparklineGroup", &mut buf);
            sparklines += buf.len();
            buf.clear();
            ws.find_all("cfRule", &mut buf);
            for cf in &buf {
                cf_total += 1;
                if cf.prefix.as_deref() == Some("x14") {
                    cf_x14 += 1;
                }
            }
            let conditions = if cf_total > cf_x14 {
                cf_total - cf_x14
            } else {
                cf_x14
            };

            let filter_lost = ws
                .child("autoFilter")
                .map(|af| parse_auto_filter(af).1)
                .unwrap_or(0);

            add("formulas", array_formulas);
            add("links", links);
            add("validations", validations);
            add("sparklines", sparklines);
            add("filters", filter_lost);
            add("conditions", conditions);
        } else if folder == "drawings" {
            let Some(dr) = archive.read_xml(&path).map_err(map_archive_err)? else {
                continue;
            };
            if dr.name == "userShapes" || dr.find("userShapes").is_some() {
                continue;
            }
            total_charts += count_nodes_ignoring_fallback(&dr, &|n| {
                n.name == "chart"
                    && n.prefix.as_deref().is_some_and(|p| {
                        p == "c"
                            || p.strip_prefix("cx")
                                .is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()))
                    })
            });
            add(
                "pictures",
                count_nodes_ignoring_fallback(&dr, &|n| n.name == "pic"),
            );
            add(
                "shapes",
                count_nodes_ignoring_fallback(&dr, &|n| {
                    matches!(n.name.as_str(), "sp" | "cxnSp" | "relIds")
                }),
            );
        } else if folder == "charts" && is_chart_xml_file(file) {
            if let Some(ch) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut plots = 0usize;
                if let Some(pa) = ch.find("plotArea") {
                    for c in &pa.children {
                        if matches!(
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
                                | "ofPieChart"
                                | "scatterChart"
                                | "bubbleChart"
                                | "radarChart"
                                | "stockChart"
                                | "surfaceChart"
                                | "surface3DChart"
                        ) {
                            plots += 1;
                        }
                    }
                }
                if plots > 1 {
                    mixed_charts += 1;
                }
            }
        } else if folder == "threadedComments" {
            if let Some(tc) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut nodes = Vec::new();
                tc.find_all("threadedComment", &mut nodes);
                threads += nodes.len();
            }
        } else if folder == "comments" || is_comments_xml_path(&path) {
            if let Some(cm) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut nodes = Vec::new();
                cm.find_all("comment", &mut nodes);
                add("comments", nodes.len());
            }
        } else if folder == "tables" {
            add("tables", 1);
        } else if folder == "pivotTables" {
            add("pivots", 1);
        } else if folder == "externalLinks" {
            add("external", 1);
        } else if path == "xl/connections.xml" {
            if let Some(conn) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut nodes = Vec::new();
                conn.find_all("connection", &mut nodes);
                add("external", nodes.len());
            }
        } else if path == "xl/cellimages.xml" {
            if let Some(ci) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut nodes = Vec::new();
                ci.find_all("cellImage", &mut nodes);
                add("pictures", nodes.len());
            }
        } else if path == "xl/richData/richValueRel.xml" {
            if let Some(rv) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut nodes = Vec::new();
                rv.find_all("rel", &mut nodes);
                add("pictures", nodes.len());
            }
        } else if path == "xl/richData/rdrichvaluestructure.xml" {
            if let Some(rs) = archive.read_xml(&path).map_err(map_archive_err)? {
                let mut count_le = 0usize;
                let mut stack = vec![&rs];
                while let Some(node) = stack.pop() {
                    if node
                        .attr("t")
                        .is_some_and(|t| t.starts_with("_linkedentity"))
                    {
                        count_le += 1;
                    }
                    for c in &node.children {
                        stack.push(c);
                    }
                }
                add("objects", count_le);
            }
        }
    }

    let chart_loss = total_charts.saturating_sub(kept_charts).max(mixed_charts);
    if chart_loss > 0 {
        lost.insert("charts", chart_loss);
    }
    if !lost.contains_key("comments") && threads > 0 {
        lost.insert("comments", threads);
    }
    Ok(lost)
}

fn renamed_sheets<F>(names: &[String], fits: F) -> HashMap<String, String>
where
    F: Fn(&str) -> bool,
{
    let mut taken: HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let mut renamed = HashMap::new();
    for name in names {
        if fits(name) {
            continue;
        }
        let base = sheet_name_from(name);
        let mut next = base.clone();
        let mut n = 2usize;
        while taken.contains(&next.to_lowercase()) {
            let suffix = format!(" {n}");
            let clipped = slice_utf16(&base, SHEET_MAX_NAME.saturating_sub(suffix.len()));
            next = format!("{}{suffix}", clipped.trim_end_matches([' ', '\'']));
            n += 1;
        }
        taken.insert(next.to_lowercase());
        renamed.insert(name.to_lowercase(), next);
    }
    renamed
}

fn rename_in_formula(
    formula: &str,
    renamed: &HashMap<String, String>,
    sheets: &HashSet<String>,
) -> String {
    if renamed.is_empty() {
        return formula.to_owned();
    }
    let bytes = formula.as_bytes();
    let mut out = String::with_capacity(formula.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < bytes.len() && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        if bytes[i] == b'\'' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < bytes.len() && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'!' {
                let inner = formula[start + 1..i - 1].replace("''", "'");
                let parts: Vec<&str> = inner.split(':').collect();
                if parts
                    .iter()
                    .any(|p| renamed.contains_key(&p.to_lowercase()))
                    && !parts.iter().any(|p| p.contains('['))
                {
                    let mapped: Vec<String> = parts
                        .iter()
                        .map(|p| {
                            renamed
                                .get(&p.to_lowercase())
                                .cloned()
                                .unwrap_or_else(|| (*p).to_owned())
                        })
                        .collect();
                    let joined = mapped.join(":").replace('\'', "''");
                    out.push('\'');
                    out.push_str(&joined);
                    out.push_str("'!");
                } else {
                    out.push_str(&formula[start..=i]);
                }
                i += 1;
                continue;
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        let is_token_char = |b: u8| {
            !b.is_ascii_whitespace()
                && !matches!(
                    b,
                    b'\''
                        | b'"'
                        | b'!'
                        | b'+'
                        | b'-'
                        | b'*'
                        | b'/'
                        | b'^'
                        | b'&'
                        | b'='
                        | b'<'
                        | b'>'
                        | b'('
                        | b')'
                        | b','
                        | b';'
                        | b':'
                        | b'{'
                        | b'}'
                        | b'%'
                        | b'@'
                        | b'#'
                )
        };
        if is_token_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_token_char(bytes[i]) {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'!' {
                let name = &formula[start..i];
                if !name.contains('[')
                    && let Some(new_name) = renamed.get(&name.to_lowercase())
                {
                    out.push('\'');
                    out.push_str(&new_name.replace('\'', "''"));
                    out.push_str("'!");
                } else {
                    out.push_str(&formula[start..=i]);
                }
                i += 1;
                continue;
            }
            if i < bytes.len() && bytes[i] == b':' {
                let first = &formula[start..i];
                let mut j = i + 1;
                while j < bytes.len() && is_token_char(bytes[j]) {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'!' {
                    let second = &formula[i + 1..j];
                    let is_span = first.starts_with('[')
                        || (sheets.contains(&first.to_lowercase())
                            && parse_a1_cell(first).is_none());
                    if is_span
                        && !first.contains('[')
                        && !second.contains('[')
                        && (renamed.contains_key(&first.to_lowercase())
                            || renamed.contains_key(&second.to_lowercase()))
                    {
                        let a = renamed
                            .get(&first.to_lowercase())
                            .map(String::as_str)
                            .unwrap_or(first);
                        let b = renamed
                            .get(&second.to_lowercase())
                            .map(String::as_str)
                            .unwrap_or(second);
                        out.push('\'');
                        out.push_str(&format!("{a}:{b}").replace('\'', "''"));
                        out.push_str("'!");
                        i = j + 1;
                        continue;
                    }
                    out.push_str(first);
                    out.push(':');
                    if !second.contains('[')
                        && let Some(nb) = renamed.get(&second.to_lowercase())
                    {
                        out.push('\'');
                        out.push_str(&nb.replace('\'', "''"));
                        out.push_str("'!");
                    } else {
                        out.push_str(second);
                        out.push('!');
                    }
                    i = j + 1;
                    continue;
                }
            }
            out.push_str(&formula[start..i]);
            continue;
        }
        let ch = formula[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn with_excel_names(book: &Value) -> Value {
    let Some(obj) = book.as_object() else {
        return book.clone();
    };
    let Some(sheets) = obj.get("sheets").and_then(Value::as_array) else {
        return book.clone();
    };
    let names: Vec<String> = sheets
        .iter()
        .filter_map(|s| s.get("name").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    let is_excel_name =
        |name: &str| utf16_len(name) <= SHEET_MAX_NAME && !name.eq_ignore_ascii_case("history");
    if names.iter().all(|n| is_excel_name(n)) {
        return book.clone();
    }
    let known: HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let renamed = renamed_sheets(&names, is_excel_name);
    let mut cloned = obj.clone();
    let mut new_sheets = Vec::with_capacity(sheets.len());
    for s in sheets {
        let Some(mut so) = s.as_object().cloned() else {
            continue;
        };
        if let Some(name) = so.get("name").and_then(Value::as_str)
            && let Some(next) = renamed.get(&name.to_lowercase())
        {
            so.insert("name".into(), Value::String(next.clone()));
        }
        if let Some(cells) = so.get_mut("cells").and_then(Value::as_object_mut) {
            for cell in cells.values_mut() {
                match cell {
                    Value::String(s) if s.starts_with('=') => {
                        *s = rename_in_formula(s, &renamed, &known);
                    }
                    Value::Object(co) => {
                        if let Some(f) = co.get("f").and_then(Value::as_str) {
                            co.insert(
                                "f".into(),
                                Value::String(rename_in_formula(f, &renamed, &known)),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        new_sheets.push(Value::Object(so));
    }
    cloned.insert("sheets".into(), Value::Array(new_sheets));
    Value::Object(cloned)
}

#[derive(Clone)]
struct ReadCell {
    row: usize,
    col: usize,
    value: Value,
    formula: Option<String>,
    error: bool,
    style: Map<String, Value>,
}

fn write_cells_with_styles(
    cells: &[ReadCell],
    styles_by_key: &mut HashMap<String, (String, Map<String, Value>)>,
    style_order: &mut Vec<(String, Map<String, Value>)>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for cell in cells {
        let style_name = if !cell.style.is_empty() {
            let key = serde_json::to_string(&cell.style).unwrap_or_default();
            if let Some((name, _)) = styles_by_key.get(&key) {
                Some(name.clone())
            } else {
                let name = format!("s{}", style_order.len() + 1);
                styles_by_key.insert(key, (name.clone(), cell.style.clone()));
                style_order.push((name.clone(), cell.style.clone()));
                Some(name)
            }
        } else {
            None
        };
        let addr = format!("{}{}", col_index_to_letters(cell.col), cell.row + 1);
        if cell.formula.is_none() && style_name.is_none() && !cell.error {
            if cell.value.is_null() {
                continue;
            }
            if let Some(s) = cell.value.as_str()
                && s.starts_with('=')
            {
                out.insert(addr, json!({ "v": s }));
            } else {
                out.insert(addr, cell.value.clone());
            }
            continue;
        }
        let mut obj = Map::new();
        if !cell.value.is_null() {
            obj.insert("v".into(), cell.value.clone());
        }
        if let Some(ref f) = cell.formula {
            obj.insert("f".into(), json!(f));
        }
        if let Some(sn) = style_name {
            obj.insert("s".into(), json!(sn));
        }
        if cell.error {
            obj.insert("error".into(), json!(true));
        }
        out.insert(addr, Value::Object(obj));
    }
    out
}

fn filtered_rows_for_sheet(book: &Value, sheet: &Map<String, Value>) -> HashSet<usize> {
    let mut out = HashSet::new();
    let Some(filter) = sheet.get("filter").and_then(Value::as_object) else {
        return out;
    };
    let Some(range_str) = filter.get("range").and_then(Value::as_str) else {
        return out;
    };
    let Some((r1, _, r2, _)) = parse_a1_range(range_str) else {
        return out;
    };
    let Some(cols) = filter.get("columns").and_then(Value::as_object) else {
        return out;
    };
    if cols.is_empty() {
        return out;
    }
    let styles = book.get("styles").and_then(Value::as_object);
    let style_has_format = |sv: Option<&Value>| -> bool {
        let Some(v) = sv else {
            return false;
        };
        if let Some(name) = v.as_str() {
            styles
                .and_then(|m| m.get(name))
                .and_then(Value::as_object)
                .and_then(|o| o.get("format"))
                .and_then(Value::as_str)
                .is_some_and(|f| !f.is_empty())
        } else {
            v.as_object()
                .and_then(|o| o.get("format"))
                .and_then(Value::as_str)
                .is_some_and(|f| !f.is_empty())
        }
    };
    let mut cell_map: HashMap<(usize, usize), (Value, bool)> = HashMap::new();
    if let Some(cells) = sheet.get("cells").and_then(Value::as_object) {
        for (addr, v) in cells {
            let Some((r, c)) = parse_a1_cell(addr) else {
                continue;
            };
            let (val, has_fmt) = match v {
                Value::Object(co) => (
                    co.get("v").cloned().unwrap_or(Value::Null),
                    style_has_format(co.get("s")),
                ),
                Value::String(s) if s.starts_with('=') => (Value::Null, false),
                other => (other.clone(), false),
            };
            cell_map.insert((r, c), (val, has_fmt));
        }
    }
    let col_filters: Vec<(usize, &Map<String, Value>)> = cols
        .iter()
        .filter_map(|(k, v)| Some((col_letters_to_index(k)?, v.as_object()?)))
        .collect();
    for row in (r1 + 1)..=r2 {
        let keep = col_filters.iter().all(|&(col, col_obj)| {
            let (val, has_fmt) = cell_map
                .get(&(row, col))
                .cloned()
                .unwrap_or((Value::Null, false));
            if let Some(values) = col_obj.get("values").and_then(Value::as_array) {
                if val.is_number() && has_fmt {
                    return true;
                }
                if val.is_null() || val.as_str() == Some("") {
                    return col_obj.get("blank").and_then(Value::as_bool) == Some(true);
                }
                let text = match &val {
                    Value::Bool(true) => "TRUE".to_owned(),
                    Value::Bool(false) => "FALSE".to_owned(),
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    _ => String::new(),
                };
                return values.iter().any(|v| v.as_str() == Some(text.as_str()));
            }
            if let Some(rules) = col_obj.get("rules").and_then(Value::as_array) {
                let and_mode = col_obj.get("and").and_then(Value::as_bool) == Some(true);
                let eval_rule = |r: &Value| -> bool {
                    let Some(ro) = r.as_object() else {
                        return false;
                    };
                    let Some(op) = ro.get("op").and_then(Value::as_str) else {
                        return false;
                    };
                    let Some(rv) = ro.get("value") else {
                        return false;
                    };
                    let to_num = |v: &Value| -> Option<f64> {
                        v.as_f64().filter(|f| f.is_finite()).or_else(|| {
                            v.as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .and_then(|s| s.parse::<f64>().ok())
                                .filter(|f| f.is_finite())
                        })
                    };
                    if let Some(target) = to_num(rv) {
                        let Some(n) = to_num(&val) else {
                            return op == "!=";
                        };
                        return match op {
                            "=" => n == target,
                            "!=" => n != target,
                            ">" => n > target,
                            ">=" => n >= target,
                            "<" => n < target,
                            "<=" => n <= target,
                            _ => false,
                        };
                    }
                    let ct = match &val {
                        Value::Null => String::new(),
                        Value::Bool(true) => "true".to_owned(),
                        Value::Bool(false) => "false".to_owned(),
                        Value::Number(n) => n.to_string().to_lowercase(),
                        Value::String(s) => s.to_lowercase(),
                        _ => String::new(),
                    };
                    let wt = match rv {
                        Value::Null => String::new(),
                        Value::Bool(true) => "true".to_owned(),
                        Value::Bool(false) => "false".to_owned(),
                        Value::Number(n) => n.to_string().to_lowercase(),
                        Value::String(s) => s.to_lowercase(),
                        _ => String::new(),
                    };
                    match op {
                        "=" => ct == wt,
                        "!=" => ct != wt,
                        ">" => ct > wt,
                        ">=" => ct >= wt,
                        "<" => ct < wt,
                        "<=" => ct <= wt,
                        _ => false,
                    }
                };
                return if and_mode {
                    rules.iter().all(eval_rule)
                } else {
                    rules.iter().any(eval_rule)
                };
            }
            true
        });
        if !keep {
            out.insert(row);
        }
    }
    out
}

/// Reads an `.xlsx` archive into a validated `workbook.json` value and exact `OfficeLoss` counts.
pub(crate) fn read_xlsx_workbook(bytes: &[u8]) -> Result<XlsxRead, OfficeError> {
    let archive = OfficeArchive::open(bytes).map_err(map_archive_err)?;
    let wb_root = archive
        .read_xml("xl/workbook.xml")
        .map_err(map_archive_err)?
        .filter(|n| n.name == "workbook")
        .ok_or(OfficeError::Invalid)?;
    let wb_rels = archive
        .relations("xl/workbook.xml")
        .map_err(map_archive_err)?;

    let date1904 = wb_root
        .child("workbookPr")
        .is_some_and(|p| is_true_attr(p.attr("date1904")));

    let (book_protection, mut unread_protection) = match wb_root.child("workbookProtection") {
        Some(node) => protection_from_node(node, BOOK_PROTECTION_FIELDS),
        None => (None, 0),
    };
    if wb_root.child("fileSharing").is_some() {
        unread_protection += 1;
    }

    let shared_strings = match archive
        .read_xml("xl/sharedStrings.xml")
        .map_err(map_archive_err)?
    {
        Some(ss) => parse_shared_strings(&ss),
        None => Vec::new(),
    };
    let styles_table = match archive.read_xml("xl/styles.xml").map_err(map_archive_err)? {
        Some(st) => XlsxStyles::parse(&st),
        None => XlsxStyles::default(),
    };

    struct RawSheetEntry {
        orig_name: String,
        part: String,
        state: String,
    }
    let mut raw_sheets = Vec::new();
    if let Some(sheets_el) = wb_root.child("sheets") {
        for sh in sheets_el.children("sheet") {
            let Some(name) = sh.attr("name") else {
                continue;
            };
            let Some(rid) = sh.attr_prefixed("r", "id").or_else(|| sh.attr("id")) else {
                continue;
            };
            let Some(rel) = wb_rels.get(rid).filter(|r| !r.external) else {
                continue;
            };
            let state = sh.attr("state").unwrap_or("visible").to_owned();
            raw_sheets.push(RawSheetEntry {
                orig_name: name.to_owned(),
                part: rel.target.clone(),
                state,
            });
        }
    }

    let all_names: Vec<String> = raw_sheets.iter().map(|s| s.orig_name.clone()).collect();
    let known_names: HashSet<String> = all_names.iter().map(|n| n.to_lowercase()).collect();
    let renamed = renamed_sheets(&all_names, |n| {
        utf16_len(n) <= SHEET_MAX_NAME && !n.trim().is_empty()
    });

    let total_sheet_count = raw_sheets.len();
    let mut kept_indices: Vec<usize> = (0..total_sheet_count.min(SHEET_MAX_SHEETS)).collect();
    if !kept_indices.is_empty()
        && kept_indices
            .iter()
            .all(|&i| raw_sheets[i].state != "visible")
        && let Some(vis) = raw_sheets.iter().position(|s| s.state == "visible")
    {
        if let Some(last) = kept_indices.last_mut() {
            *last = vis;
        }
    }

    let mut styles_by_key: HashMap<String, (String, Map<String, Value>)> = HashMap::new();
    let mut style_order: Vec<(String, Map<String, Value>)> = Vec::new();

    let mut sheets_out: Vec<Map<String, Value>> = Vec::new();
    let mut sheet_orig_names: Vec<(String, String, XmlNode)> = Vec::new();
    let mut all_blanks: Vec<(usize, Vec<ReadCell>)> = Vec::new();

    let mut total_cells = 0usize;
    let mut lost_rows = 0usize;
    let mut lost_cols: HashSet<usize> = HashSet::new();
    let mut lost_cells = 0usize;
    let mut lost_merges = 0usize;
    let mut lost_formulas = 0usize;
    let mut lost_texts = 0usize;
    let mut lost_hidden = 0usize;
    let mut lost_filters = 0usize;

    for raw_idx in kept_indices {
        let entry = &raw_sheets[raw_idx];
        let ws = archive
            .read_xml(&entry.part)
            .map_err(map_archive_err)?
            .ok_or(OfficeError::Invalid)?;
        let out_name = renamed
            .get(&entry.orig_name.to_lowercase())
            .cloned()
            .unwrap_or_else(|| entry.orig_name.clone());

        let rest_hidden = ws
            .child("sheetFormatPr")
            .is_some_and(|n| is_true_attr(n.attr("zeroHeight")));
        let (sheet_protection, prot_unread) = match ws.child("sheetProtection") {
            Some(node) => protection_from_node(node, SHEET_PROTECTION_FIELDS),
            None => (None, 0),
        };
        unread_protection += prot_unread;
        if ws.find("protectedRange").is_some() {
            unread_protection += 1;
        }
        let guarded = sheet_protection.is_some();

        // Collect merged ranges and non-master cells.
        let mut raw_merges = Vec::new();
        let mut covered_non_master: HashSet<(usize, usize)> = HashSet::new();
        if let Some(mc) = ws.child("mergeCells") {
            for m in mc.children("mergeCell") {
                if let Some(rstr) = m.attr("ref")
                    && let Some((r1, c1, r2, c2)) = parse_a1_range(rstr)
                {
                    raw_merges.push((r1, c1, r2, c2));
                    if (r2 - r1 + 1).saturating_mul(c2 - c1 + 1) <= 10_000 {
                        for r in r1..=r2 {
                            for c in c1..=c2 {
                                if r != r1 || c != c1 {
                                    covered_non_master.insert((r, c));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Columns: widths, hidden, and protection spread.
        let mut col_widths = Map::new();
        let mut hidden_col_spans: Vec<(usize, usize)> = Vec::new();
        let mut spread_protection = false;
        if let Some(cols_node) = ws.child("cols") {
            for col in cols_node.children("col") {
                let min_c = col
                    .attr("min")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let max_c = col
                    .attr("max")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(min_c);
                if min_c == 0 || max_c < min_c {
                    continue;
                }
                let start = (min_c - 1).min(EXCEL_LAST_COL);
                let end = (max_c - 1).min(EXCEL_LAST_COL);
                let width_opt = col
                    .attr("width")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|w| w.is_finite() && *w >= 0.0);
                let hidden =
                    is_true_attr(col.attr("hidden")) || width_opt.is_some_and(|w| w == 0.0);
                if hidden {
                    hidden_col_spans.push((start, end));
                }
                if let Some(w) = width_opt
                    && w > 0.0
                {
                    let px = px_of_width(w);
                    if px != DEFAULT_COLUMN_WIDTH && px >= 2 {
                        let capped = (px as f64).min(SHEET_MAX_WIDTH) as i64;
                        for ci in start..=end.min(SHEET_MAX_COLS.saturating_sub(1)) {
                            col_widths.insert(col_index_to_letters(ci), json!(capped));
                        }
                    }
                }
                if guarded
                    && let Some(si) = col.attr("style").and_then(|s| s.parse::<usize>().ok())
                    && styles_table.opens_protection(si)
                {
                    spread_protection = true;
                }
            }
        }

        // Rows and cells.
        let mut filled_cells: Vec<ReadCell> = Vec::new();
        let mut blank_cells: Vec<ReadCell> = Vec::new();
        let mut row_heights = Map::new();
        let mut hidden_row_set: BTreeSet<usize> = BTreeSet::new();
        let mut explicit_row_hidden: HashMap<usize, bool> = HashMap::new();
        let mut last_lost_row: Option<usize> = None;

        // Pre-scan shared formula masters so followers resolve regardless of XML order.
        let mut shared_masters: HashMap<String, (usize, usize, String)> = HashMap::new();
        if let Some(sd) = ws.child("sheetData") {
            let mut scan_row_num = 0usize;
            for row_node in sd.children("row") {
                let row_num = row_node
                    .attr("r")
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&n| n >= 1)
                    .unwrap_or(scan_row_num + 1);
                scan_row_num = row_num;
                let row_idx = row_num - 1;
                let mut scan_col_idx = 0usize;
                for c_node in row_node.children("c") {
                    let (r_idx, c_idx) = match c_node.attr("r").and_then(parse_a1_cell) {
                        Some(pair) => {
                            scan_col_idx = pair.1 + 1;
                            pair
                        }
                        None => {
                            let pair = (row_idx, scan_col_idx);
                            scan_col_idx += 1;
                            pair
                        }
                    };
                    if let Some(fn_) = c_node.child("f")
                        && fn_.attr("t") == Some("shared")
                        && let Some(si) = fn_.attr("si").filter(|s| !s.is_empty())
                    {
                        let ft = fn_.text.trim();
                        if !ft.is_empty() {
                            shared_masters.entry(si.to_owned()).or_insert((
                                r_idx,
                                c_idx,
                                ft.to_owned(),
                            ));
                        }
                    }
                }
            }
        }

        if let Some(sd) = ws.child("sheetData") {
            let mut auto_row_num = 0usize;
            for row_node in sd.children("row") {
                let row_num = row_node
                    .attr("r")
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&n| n >= 1)
                    .unwrap_or(auto_row_num + 1);
                auto_row_num = row_num;
                let row_idx = row_num - 1;

                let ht_opt = row_node
                    .attr("ht")
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|h| h.is_finite() && *h >= 0.0);
                let is_flat = ht_opt.is_some_and(|h| h == 0.0);
                let is_row_hidden = is_true_attr(row_node.attr("hidden")) || is_flat;
                explicit_row_hidden.insert(row_idx, is_row_hidden);
                if row_idx < SHEET_MAX_ROWS && is_row_hidden {
                    hidden_row_set.insert(row_idx);
                } else if row_idx >= SHEET_MAX_ROWS && is_row_hidden != rest_hidden {
                    lost_hidden += 1;
                }
                if row_idx < SHEET_MAX_ROWS
                    && let Some(ht) = ht_opt
                    && ht > 0.0
                {
                    let px = px_of_height(ht);
                    if px != DEFAULT_ROW_HEIGHT && px >= 4 {
                        row_heights.insert(
                            row_num.to_string(),
                            json!((px as f64).min(SHEET_MAX_HEIGHT) as i64),
                        );
                    }
                }
                if guarded
                    && let Some(si) = row_node.attr("s").and_then(|s| s.parse::<usize>().ok())
                    && styles_table.opens_protection(si)
                {
                    spread_protection = true;
                }

                let mut auto_col_idx = 0usize;
                for c_node in row_node.children("c") {
                    let (r_idx, c_idx) = match c_node.attr("r").and_then(parse_a1_cell) {
                        Some(pair) => {
                            auto_col_idx = pair.1 + 1;
                            pair
                        }
                        None => {
                            let pair = (row_idx, auto_col_idx);
                            auto_col_idx += 1;
                            pair
                        }
                    };
                    if covered_non_master.contains(&(r_idx, c_idx)) {
                        continue;
                    }
                    let xf_idx = c_node.attr("s").and_then(|s| s.parse::<usize>().ok());
                    if r_idx >= SHEET_MAX_ROWS || c_idx >= SHEET_MAX_COLS {
                        if guarded && xf_idx.is_some_and(|si| styles_table.opens_protection(si)) {
                            spread_protection = true;
                        }
                        let has_content = c_node.child("f").is_some()
                            || c_node.child("v").is_some_and(|v| !v.text.is_empty())
                            || c_node.child("is").is_some_and(|i| !i.all_text().is_empty());
                        if has_content {
                            if r_idx >= SHEET_MAX_ROWS {
                                if last_lost_row != Some(r_idx) {
                                    lost_rows += 1;
                                    last_lost_row = Some(r_idx);
                                }
                            } else {
                                lost_cols.insert(c_idx);
                            }
                        }
                        continue;
                    }

                    let cell_type = c_node.attr("t").unwrap_or("n");
                    let f_node = c_node.child("f");
                    let formula_raw = if let Some(fn_) = f_node {
                        let ft = fn_.text.trim();
                        if fn_.attr("t") == Some("shared") && ft.is_empty() {
                            let Some(si) = fn_.attr("si").filter(|s| !s.is_empty()) else {
                                return Err(OfficeError::NeedsHost);
                            };
                            let Some((base_r, base_c, master_f)) = shared_masters.get(si) else {
                                return Err(OfficeError::NeedsHost);
                            };
                            let dr = r_idx as isize - *base_r as isize;
                            let dc = c_idx as isize - *base_c as isize;
                            let shifted = shift_shared_formula(master_f, dr, dc);
                            Some(rename_in_formula(&shifted, &renamed, &known_names))
                        } else if ft.is_empty() {
                            None
                        } else {
                            Some(rename_in_formula(ft, &renamed, &known_names))
                        }
                    } else {
                        None
                    };

                    let mut is_error = false;
                    let mut raw_text_len = 0usize;
                    let value = match cell_type {
                        "s" => {
                            let idx = c_node
                                .child("v")
                                .and_then(|v| v.text.trim().parse::<usize>().ok());
                            match idx.and_then(|i| shared_strings.get(i)) {
                                Some(s) => {
                                    raw_text_len = utf16_len(s);
                                    Value::String(slice_utf16(s, SHEET_MAX_TEXT).to_owned())
                                }
                                None => Value::Null,
                            }
                        }
                        "inlineStr" => match c_node.child("is") {
                            Some(is_node) => {
                                let mut s = String::new();
                                for ch in &is_node.children {
                                    if ch.name == "t" {
                                        s.push_str(&ch.text);
                                    } else if ch.name == "r" {
                                        for rc in &ch.children {
                                            if rc.name == "t" {
                                                s.push_str(&rc.text);
                                            }
                                        }
                                    }
                                }
                                raw_text_len = utf16_len(&s);
                                Value::String(slice_utf16(&s, SHEET_MAX_TEXT).to_owned())
                            }
                            None => Value::Null,
                        },
                        "str" => match c_node.child("v") {
                            Some(v) => {
                                raw_text_len = utf16_len(&v.text);
                                Value::String(slice_utf16(&v.text, SHEET_MAX_TEXT).to_owned())
                            }
                            None => Value::Null,
                        },
                        "b" => match c_node.child("v") {
                            Some(v) => Value::Bool(is_true_attr(Some(v.text.trim()))),
                            None => Value::Null,
                        },
                        "e" => match c_node.child("v") {
                            Some(v) if !v.text.is_empty() => {
                                is_error = true;
                                raw_text_len = utf16_len(&v.text);
                                Value::String(slice_utf16(&v.text, SHEET_MAX_TEXT).to_owned())
                            }
                            _ => Value::Null,
                        },
                        "d" => match c_node.child("v") {
                            Some(v) if !v.text.trim().is_empty() => {
                                match parse_iso_date_to_excel_serial(&v.text) {
                                    Some(serial) => json_number_from_f64(serial),
                                    None => Value::Null,
                                }
                            }
                            _ => Value::Null,
                        },
                        _ => match c_node.child("v") {
                            Some(v) if !v.text.trim().is_empty() => {
                                match v.text.trim().parse::<f64>() {
                                    Ok(n) if n.is_finite() => {
                                        let adj = if date1904
                                            && xf_idx
                                                .is_some_and(|si| styles_table.is_date_style(si))
                                        {
                                            n + 1_462.0
                                        } else {
                                            n
                                        };
                                        json_number_from_f64(adj)
                                    }
                                    _ => Value::Null,
                                }
                            }
                            _ => Value::Null,
                        },
                    };

                    let style = xf_idx
                        .map(|si| styles_table.style_for(si, guarded))
                        .unwrap_or_default();

                    if value.is_null() && formula_raw.is_none() {
                        if style.contains_key("fill")
                            || style.contains_key("border")
                            || style.contains_key("unlocked")
                        {
                            blank_cells.push(ReadCell {
                                row: r_idx,
                                col: c_idx,
                                value: Value::Null,
                                formula: None,
                                error: false,
                                style,
                            });
                        }
                        continue;
                    }

                    if raw_text_len > SHEET_MAX_TEXT {
                        lost_texts += 1;
                    }
                    let kept_formula = match formula_raw {
                        Some(ref f) if utf16_len(f) >= SHEET_MAX_FORMULA => {
                            lost_formulas += 1;
                            None
                        }
                        Some(f) => Some(normal_formula(&f)),
                        None => None,
                    };

                    filled_cells.push(ReadCell {
                        row: r_idx,
                        col: c_idx,
                        value,
                        formula: kept_formula,
                        error: is_error,
                        style,
                    });
                }
            }
        }

        if rest_hidden {
            for r in 0..SHEET_MAX_ROWS {
                if !explicit_row_hidden.contains_key(&r) {
                    hidden_row_set.insert(r);
                }
            }
        }

        if spread_protection {
            unread_protection += 1;
        }

        let mut sheet_obj = Map::new();
        sheet_obj.insert("name".into(), json!(out_name));
        if entry.state == "hidden" {
            sheet_obj.insert("hidden".into(), json!(true));
        } else if entry.state == "veryHidden" {
            sheet_obj.insert("hidden".into(), json!("very"));
        }

        let mut row_spans: Vec<(usize, usize)> =
            hidden_row_set.into_iter().map(|r| (r, r)).collect();
        if rest_hidden {
            row_spans.push((SHEET_MAX_ROWS, EXCEL_LAST_ROW));
        }
        let hidden_rows_text = lines_text(true, &row_spans);
        if !hidden_rows_text.is_empty() {
            sheet_obj.insert("hiddenRows".into(), json!(hidden_rows_text));
        }
        let hidden_cols_text = lines_text(false, &hidden_col_spans);
        if !hidden_cols_text.is_empty() {
            sheet_obj.insert("hiddenColumns".into(), json!(hidden_cols_text));
        }
        if let Some(prot) = sheet_protection {
            sheet_obj.insert("protection".into(), Value::Object(prot));
        }
        if !col_widths.is_empty() {
            sheet_obj.insert("columns".into(), Value::Object(col_widths));
        }
        if !row_heights.is_empty() {
            sheet_obj.insert("rows".into(), Value::Object(row_heights));
        }

        let mut kept_merges = Vec::new();
        for &(r1, c1, r2, c2) in &raw_merges {
            if r2 < SHEET_MAX_ROWS
                && c2 < SHEET_MAX_COLS
                && (r1 != r2 || c1 != c2)
                && kept_merges.len() < SHEET_MAX_MERGES
            {
                kept_merges.push(range_name(r1, c1, r2, c2));
            }
        }
        lost_merges += raw_merges.len().saturating_sub(kept_merges.len());
        if !kept_merges.is_empty() {
            sheet_obj.insert("merges".into(), json!(kept_merges));
        }

        if let Some(pane) = ws
            .child("sheetViews")
            .and_then(|sv| sv.child("sheetView"))
            .and_then(|v| v.child("pane"))
            .filter(|p| p.attr("state") == Some("frozen"))
        {
            let x_split = pane
                .attr("xSplit")
                .and_then(|s| s.parse::<f64>().ok())
                .map(|n| n.round() as usize)
                .unwrap_or(0);
            let y_split = pane
                .attr("ySplit")
                .and_then(|s| s.parse::<f64>().ok())
                .map(|n| n.round() as usize)
                .unwrap_or(0);
            if x_split > 0 || y_split > 0 {
                let mut fz = Map::new();
                if y_split > 0 {
                    fz.insert("rows".into(), json!(y_split.min(SHEET_MAX_ROWS - 1)));
                }
                if x_split > 0 {
                    fz.insert("columns".into(), json!(x_split.min(SHEET_MAX_COLS - 1)));
                }
                sheet_obj.insert("freeze".into(), Value::Object(fz));
            }
        }

        let room = SHEET_MAX_CELLS.saturating_sub(total_cells);
        let take_n = filled_cells.len().min(room);
        lost_cells += filled_cells.len().saturating_sub(take_n);
        total_cells += take_n;
        let written_cells = write_cells_with_styles(
            &filled_cells[..take_n],
            &mut styles_by_key,
            &mut style_order,
        );
        sheet_obj.insert("cells".into(), Value::Object(written_cells));

        let sheet_idx = sheets_out.len();
        all_blanks.push((sheet_idx, blank_cells));
        sheets_out.push(sheet_obj);
        sheet_orig_names.push((entry.orig_name.clone(), entry.part.clone(), ws));
    }

    for (sheet_idx, blanks) in all_blanks {
        let has_prot = sheets_out[sheet_idx].contains_key("protection");
        for blank in blanks {
            if total_cells >= SHEET_MAX_CELLS || style_order.len() >= SHEET_MAX_STYLES {
                if has_prot {
                    unread_protection += 1;
                }
                break;
            }
            let extra = write_cells_with_styles(&[blank], &mut styles_by_key, &mut style_order);
            if let Some(cells_map) = sheets_out[sheet_idx]
                .get_mut("cells")
                .and_then(Value::as_object_mut)
            {
                for (k, v) in extra {
                    cells_map.entry(k).or_insert(v);
                }
            }
            total_cells += 1;
        }
    }

    let mut styles_map = Map::new();
    for (name, st) in style_order {
        styles_map.insert(name, Value::Object(st));
    }

    // Attach filters and charts validated against parse_workbook_validate.
    let mut kept_charts_total = 0usize;
    for (idx, (orig_name, part, ws)) in sheet_orig_names.iter().enumerate() {
        let has_auto_filter = ws.child("autoFilter").is_some();
        if let Some(af_node) = ws.child("autoFilter") {
            let (flt_opt, _) = parse_auto_filter(af_node);
            if let Some(flt) = flt_opt {
                let test_book = json!({
                    "sheets": [{ "name": "Sheet1", "cells": {}, "filter": flt.clone() }]
                });
                if parse_workbook_validate(&test_book.to_string()).is_ok() {
                    sheets_out[idx].insert("filter".into(), flt);
                }
            }
        }
        if has_auto_filter && !sheets_out[idx].contains_key("filter") {
            lost_filters += 1;
        }
        let charts = read_sheet_charts(&archive, part, ws, orig_name, &sheets_out[idx]);
        if !charts.is_empty() {
            kept_charts_total += charts.len();
            sheets_out[idx].insert("charts".into(), Value::Array(charts));
        }
    }

    // Remove rows hidden only by active autoFilter from manual hiddenRows.
    let temp_book = {
        let mut bm = Map::new();
        if !styles_map.is_empty() {
            bm.insert("styles".into(), Value::Object(styles_map.clone()));
        }
        bm.insert(
            "sheets".into(),
            Value::Array(sheets_out.iter().cloned().map(Value::Object).collect()),
        );
        Value::Object(bm)
    };
    for sheet in &mut sheets_out {
        if sheet.contains_key("filter") && sheet.contains_key("hiddenRows") {
            let filtered = filtered_rows_for_sheet(&temp_book, sheet);
            let mut remaining_spans = Vec::new();
            for (from, to) in hidden_spans(sheet, true) {
                if to >= SHEET_MAX_ROWS {
                    remaining_spans.push((from, to));
                } else {
                    for r in from..=to {
                        if !filtered.contains(&r) {
                            remaining_spans.push((r, r));
                        }
                    }
                }
            }
            let next_text = lines_text(true, &remaining_spans);
            if next_text.is_empty() {
                sheet.remove("hiddenRows");
            } else {
                sheet.insert("hiddenRows".into(), json!(next_text));
            }
        }
    }

    if sheets_out.is_empty() {
        let mut empty_sheet = Map::new();
        empty_sheet.insert("name".into(), json!("Sheet1"));
        empty_sheet.insert("cells".into(), Value::Object(Map::new()));
        sheets_out.push(empty_sheet);
    }

    let mut book_map = Map::new();
    if !styles_map.is_empty() {
        book_map.insert("styles".into(), Value::Object(styles_map));
    }
    book_map.insert(
        "sheets".into(),
        Value::Array(sheets_out.into_iter().map(Value::Object).collect()),
    );
    if let Some(prot) = book_protection {
        book_map.insert("protection".into(), Value::Object(prot));
    }
    let book = Value::Object(book_map);

    let mut counts = compute_xlsx_part_losses(&archive, kept_charts_total)?;
    let mut add_count = |k: &'static str, n: usize| {
        if n > 0 {
            *counts.entry(k).or_insert(0) += n;
        }
    };
    add_count("rows", lost_rows);
    add_count("columns", lost_cols.len());
    add_count("cells", lost_cells);
    add_count(
        "sheets",
        total_sheet_count.saturating_sub(total_sheet_count.min(SHEET_MAX_SHEETS)),
    );
    add_count("texts", lost_texts);
    add_count("formulas", lost_formulas);
    add_count("merges", lost_merges);
    add_count("filters", lost_filters);
    add_count("hidden", lost_hidden);
    add_count("protection", unread_protection);

    Ok(XlsxRead {
        book,
        lost: office_losses_ordered(&counts),
    })
}

pub(crate) fn xlsx_file_lost(
    bytes: &[u8],
    before: bool,
) -> Result<Vec<(String, usize)>, OfficeError> {
    let read = read_xlsx_workbook(bytes)?;
    let written = format!(
        "{}\n",
        serde_json::to_string_pretty(&read.book).map_err(|_| OfficeError::Invalid)?
    );
    if parse_workbook_validate(&written).is_err() {
        return Err(OfficeError::Invalid);
    }
    if written.len() > MAX_DISK_FILE_BYTES {
        return Err(OfficeError::TooLarge);
    }
    if !before {
        return Ok(read.lost);
    }
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for (k, v) in &read.lost {
        if let Some(&static_k) = OFFICE_LOSSES_ORDER.iter().find(|&&o| o == k.as_str()) {
            counts.insert(static_k, *v);
        }
    }
    if read.book.get("protection").is_some() {
        *counts.entry("protection").or_insert(0) += 1;
    }
    if let Some(sheets) = read.book.get("sheets").and_then(Value::as_array) {
        for s in sheets {
            let Some(so) = s.as_object() else {
                continue;
            };
            let mut hidden = 0usize;
            if so.get("hidden").is_some() {
                hidden += 1;
            }
            if let Some(hr) = so.get("hiddenRows").and_then(Value::as_array) {
                hidden += hr.len();
            }
            if let Some(hc) = so.get("hiddenColumns").and_then(Value::as_array) {
                hidden += hc.len();
            }
            if hidden > 0 {
                *counts.entry("hidden").or_insert(0) += hidden;
            }
            if so.get("protection").is_some() {
                *counts.entry("protection").or_insert(0) += 1;
            }
        }
    }
    Ok(office_losses_ordered(&counts))
}

pub(crate) fn xlsx_summary(bytes: &[u8]) -> Result<Value, OfficeError> {
    let read = read_xlsx_workbook(bytes)?;
    let written = format!(
        "{}\n",
        serde_json::to_string_pretty(&read.book).map_err(|_| OfficeError::Invalid)?
    );
    if parse_workbook_validate(&written).is_err() {
        return Err(OfficeError::Invalid);
    }
    if written.len() > MAX_DISK_FILE_BYTES {
        return Err(OfficeError::TooLarge);
    }

    let sheets_arr = read
        .book
        .get("sheets")
        .and_then(Value::as_array)
        .ok_or(OfficeError::Invalid)?;
    let mut formulas = 0usize;
    let mut merges = 0usize;
    let mut charts = 0usize;
    for s in sheets_arr {
        if let Some(m) = s.get("merges").and_then(Value::as_array) {
            merges += m.len();
        }
        if let Some(c) = s.get("charts").and_then(Value::as_array) {
            charts += c.len();
        }
        if let Some(cells) = s.get("cells").and_then(Value::as_object) {
            for cell in cells.values() {
                let is_formula = match cell {
                    Value::String(st) => st.starts_with('='),
                    Value::Object(o) => o.get("f").and_then(Value::as_str).is_some(),
                    _ => false,
                };
                if is_formula {
                    formulas += 1;
                }
            }
        }
    }

    let archive = OfficeArchive::open(bytes).map_err(map_archive_err)?;
    let mut drawn_charts = 0usize;
    let mut drawn_pictures = 0usize;
    for path in archive.paths() {
        if let Some(rest) = path.strip_prefix("xl/drawings/drawing")
            && let Some(digits) = rest.strip_suffix(".xml")
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && let Some(dr) = archive.read_xml(path).map_err(map_archive_err)?
        {
            let mut nodes = Vec::new();
            dr.find_all("chart", &mut nodes);
            drawn_charts += nodes
                .iter()
                .filter(|n| n.prefix.as_deref() == Some("c"))
                .count();
            nodes.clear();
            dr.find_all("pic", &mut nodes);
            drawn_pictures += nodes
                .iter()
                .filter(|n| n.prefix.as_deref() == Some("xdr"))
                .count();
        }
    }

    let lost_json: Vec<Value> = read
        .lost
        .iter()
        .map(|(kind, count)| json!({ "kind": kind, "count": count }))
        .collect();

    Ok(json!({
        "format": "xlsx",
        "sheets": sheets_arr.len(),
        "formulas": formulas,
        "merges": merges,
        "charts": charts,
        "droppedCharts": drawn_charts.saturating_sub(charts),
        "droppedPictures": drawn_pictures,
        "lost": lost_json,
    }))
}

// ---------------------------------------------------------------------------
// XLSX Writer (workbook.json -> .xlsx OOXML archive)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct OutCell {
    value: Value,
    formula: Option<String>,
    error: bool,
    style: Map<String, Value>,
}

fn merge_style_maps(base: &mut Map<String, Value>, overlay: &Map<String, Value>) {
    for (k, v) in overlay {
        if k == "border"
            && let (Some(Value::Object(bb)), Some(Value::Object(ob))) =
                (base.get_mut("border"), Some(v))
        {
            for (side, sv) in ob {
                bb.insert(side.clone(), sv.clone());
            }
        } else {
            base.insert(k.clone(), v.clone());
        }
    }
}

fn resolve_style_value(book: &Value, sv: Option<&Value>) -> Map<String, Value> {
    let Some(v) = sv else {
        return Map::new();
    };
    if let Some(name) = v.as_str() {
        return book
            .get("styles")
            .and_then(Value::as_object)
            .and_then(|m| m.get(name))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
    }
    v.as_object().cloned().unwrap_or_default()
}

fn resolve_out_cells(
    book: &Value,
    sheet: &Map<String, Value>,
) -> BTreeMap<(usize, usize), OutCell> {
    let mut grid: BTreeMap<(usize, usize), OutCell> = BTreeMap::new();
    if let Some(fmts) = sheet.get("formats").and_then(Value::as_array) {
        for f in fmts {
            let Some(fo) = f.as_object() else {
                continue;
            };
            let Some((r1, c1, r2, c2)) = fo
                .get("range")
                .and_then(Value::as_str)
                .and_then(parse_a1_range)
            else {
                continue;
            };
            let st = resolve_style_value(book, fo.get("style"));
            if st.is_empty() {
                continue;
            }
            for r in r1..=r2 {
                for c in c1..=c2 {
                    let entry = grid.entry((r, c)).or_default();
                    merge_style_maps(&mut entry.style, &st);
                }
            }
        }
    }
    if let Some(cells) = sheet.get("cells").and_then(Value::as_object) {
        for (addr, input) in cells {
            let Some((r, c)) = parse_a1_cell(addr) else {
                continue;
            };
            let entry = grid.entry((r, c)).or_default();
            match input {
                Value::Null | Value::Bool(_) | Value::Number(_) => {
                    entry.value = input.clone();
                }
                Value::String(s) => {
                    if s.starts_with('=') {
                        entry.formula = Some(normal_formula(s));
                    } else {
                        entry.value = Value::String(s.clone());
                    }
                }
                Value::Object(co) => {
                    if let Some(f) = co.get("f").and_then(Value::as_str) {
                        entry.formula = Some(normal_formula(f));
                    }
                    if let Some(v) = co.get("v") {
                        entry.value = v.clone();
                    }
                    if co.get("error").and_then(Value::as_bool) == Some(true)
                        && entry.value.as_str().is_some_and(|s| !s.is_empty())
                    {
                        entry.error = true;
                    }
                    let st = resolve_style_value(book, co.get("s"));
                    if !st.is_empty() {
                        merge_style_maps(&mut entry.style, &st);
                    }
                }
                Value::Array(_) => {}
            }
        }
    }
    grid.retain(|_, c| !c.value.is_null() || c.formula.is_some() || !c.style.is_empty());
    grid
}

fn hex_argb(hex: &str) -> String {
    let trimmed = hex.trim_start_matches('#');
    if trimmed.len() == 3 {
        let mut chars = trimmed.chars();
        let a = chars.next().unwrap_or('0');
        let b = chars.next().unwrap_or('0');
        let c = chars.next().unwrap_or('0');
        format!("FF{a}{a}{b}{b}{c}{c}").to_ascii_uppercase()
    } else {
        format!("FF{}", trimmed.to_ascii_uppercase())
    }
}

struct StyleWriter {
    num_fmts: Vec<(u32, String)>,
    num_fmt_idx: HashMap<String, u32>,
    fonts: Vec<String>,
    font_idx: HashMap<String, usize>,
    fills: Vec<String>,
    fill_idx: HashMap<String, usize>,
    borders: Vec<String>,
    border_idx: HashMap<String, usize>,
    xfs: Vec<String>,
    xf_idx: HashMap<String, usize>,
}

impl StyleWriter {
    fn new() -> Self {
        let default_font = "<font><sz val=\"11\"/><name val=\"Calibri\"/></font>".to_owned();
        let fill_none = "<fill><patternFill patternType=\"none\"/></fill>".to_owned();
        let fill_gray = "<fill><patternFill patternType=\"gray125\"/></fill>".to_owned();
        let default_border =
            "<border><left/><right/><top/><bottom/><diagonal/></border>".to_owned();
        let default_xf =
            "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>".to_owned();

        let mut font_idx = HashMap::new();
        font_idx.insert(default_font.clone(), 0);
        let mut fill_idx = HashMap::new();
        fill_idx.insert(fill_none.clone(), 0);
        fill_idx.insert(fill_gray.clone(), 1);
        let mut border_idx = HashMap::new();
        border_idx.insert(default_border.clone(), 0);
        let mut xf_idx = HashMap::new();
        xf_idx.insert(default_xf.clone(), 0);

        Self {
            num_fmts: Vec::new(),
            num_fmt_idx: HashMap::new(),
            fonts: vec![default_font],
            font_idx,
            fills: vec![fill_none, fill_gray],
            fill_idx,
            borders: vec![default_border],
            border_idx,
            xfs: vec![default_xf],
            xf_idx,
        }
    }

    fn intern_style(&mut self, style: &Map<String, Value>) -> usize {
        if style.is_empty() {
            return 0;
        }
        let num_fmt_id = if let Some(fmt) = style.get("format").and_then(Value::as_str) {
            if let Some(&id) = self.num_fmt_idx.get(fmt) {
                id
            } else {
                let id = 164 + self.num_fmts.len() as u32;
                self.num_fmts.push((id, fmt.to_owned()));
                self.num_fmt_idx.insert(fmt.to_owned(), id);
                id
            }
        } else {
            0
        };

        let mut font_xml = String::from("<font>");
        if style.get("bold").and_then(Value::as_bool) == Some(true) {
            font_xml.push_str("<b/>");
        }
        if style.get("italic").and_then(Value::as_bool) == Some(true) {
            font_xml.push_str("<i/>");
        }
        if style.get("underline").and_then(Value::as_bool) == Some(true) {
            font_xml.push_str("<u/>");
        }
        if style.get("strike").and_then(Value::as_bool) == Some(true) {
            font_xml.push_str("<strike/>");
        }
        let sz = style.get("size").and_then(Value::as_f64).unwrap_or(11.0);
        font_xml.push_str(&format!("<sz val=\"{sz}\"/>"));
        if let Some(c) = style.get("color").and_then(Value::as_str) {
            font_xml.push_str(&format!("<color rgb=\"{}\"/>", hex_argb(c)));
        }
        let fname = style
            .get("font")
            .and_then(Value::as_str)
            .unwrap_or("Calibri");
        font_xml.push_str(&format!("<name val=\"{}\"/>", escape_xml(fname)));
        font_xml.push_str("</font>");
        let font_id = if let Some(&idx) = self.font_idx.get(&font_xml) {
            idx
        } else {
            let idx = self.fonts.len();
            self.fonts.push(font_xml.clone());
            self.font_idx.insert(font_xml, idx);
            idx
        };

        let fill_id = if let Some(fill_c) = style.get("fill").and_then(Value::as_str) {
            let xml = format!(
                "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"{}\"/></patternFill></fill>",
                hex_argb(fill_c)
            );
            if let Some(&idx) = self.fill_idx.get(&xml) {
                idx
            } else {
                let idx = self.fills.len();
                self.fills.push(xml.clone());
                self.fill_idx.insert(xml, idx);
                idx
            }
        } else {
            0
        };

        let border_id = if let Some(border) = style.get("border").and_then(Value::as_object) {
            let mut bxml = String::from("<border>");
            for side in ["left", "right", "top", "bottom"] {
                if let Some(so) = border.get(side).and_then(Value::as_object)
                    && let Some(st) = so.get("style").and_then(Value::as_str)
                {
                    if let Some(c) = so.get("color").and_then(Value::as_str) {
                        bxml.push_str(&format!(
                            "<{side} style=\"{st}\"><color rgb=\"{}\"/></{side}>",
                            hex_argb(c)
                        ));
                    } else {
                        bxml.push_str(&format!("<{side} style=\"{st}\"/>"));
                    }
                } else {
                    bxml.push_str(&format!("<{side}/>"));
                }
            }
            bxml.push_str("<diagonal/></border>");
            if let Some(&idx) = self.border_idx.get(&bxml) {
                idx
            } else {
                let idx = self.borders.len();
                self.borders.push(bxml.clone());
                self.border_idx.insert(bxml, idx);
                idx
            }
        } else {
            0
        };

        let align = style.get("align").and_then(Value::as_str);
        let valign = style
            .get("valign")
            .and_then(Value::as_str)
            .map(|v| if v == "middle" { "center" } else { v });
        let wrap = style.get("wrap").and_then(Value::as_bool) == Some(true);
        let has_align = align.is_some() || valign.is_some() || wrap;

        let unlocked = style.get("unlocked").and_then(Value::as_bool) == Some(true);
        let hide_formula = style.get("hideFormula").and_then(Value::as_bool) == Some(true);
        let has_prot = unlocked || hide_formula;

        let mut xf = format!(
            "<xf numFmtId=\"{num_fmt_id}\" fontId=\"{font_id}\" fillId=\"{fill_id}\" borderId=\"{border_id}\" xfId=\"0\""
        );
        if num_fmt_id > 0 {
            xf.push_str(" applyNumberFormat=\"1\"");
        }
        if font_id > 0 {
            xf.push_str(" applyFont=\"1\"");
        }
        if fill_id > 0 {
            xf.push_str(" applyFill=\"1\"");
        }
        if border_id > 0 {
            xf.push_str(" applyBorder=\"1\"");
        }
        if has_align {
            xf.push_str(" applyAlignment=\"1\"");
        }
        if has_prot {
            xf.push_str(" applyProtection=\"1\"");
        }
        if !has_align && !has_prot {
            xf.push_str("/>");
        } else {
            xf.push('>');
            if has_align {
                xf.push_str("<alignment");
                if let Some(h) = align {
                    xf.push_str(&format!(" horizontal=\"{h}\""));
                }
                if let Some(v) = valign {
                    xf.push_str(&format!(" vertical=\"{v}\""));
                }
                if wrap {
                    xf.push_str(" wrapText=\"1\"");
                }
                xf.push_str("/>");
            }
            if has_prot {
                let locked = if unlocked { "0" } else { "1" };
                let hidden = if hide_formula { "1" } else { "0" };
                xf.push_str(&format!(
                    "<protection locked=\"{locked}\" hidden=\"{hidden}\"/>"
                ));
            }
            xf.push_str("</xf>");
        }

        if let Some(&idx) = self.xf_idx.get(&xf) {
            idx
        } else {
            let idx = self.xfs.len();
            self.xfs.push(xf.clone());
            self.xf_idx.insert(xf, idx);
            idx
        }
    }

    fn to_xml(&self) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
        );
        if !self.num_fmts.is_empty() {
            out.push_str(&format!("<numFmts count=\"{}\">", self.num_fmts.len()));
            for (id, code) in &self.num_fmts {
                out.push_str(&format!(
                    "<numFmt numFmtId=\"{id}\" formatCode=\"{}\"/>",
                    escape_xml(code)
                ));
            }
            out.push_str("</numFmts>");
        }
        out.push_str(&format!("<fonts count=\"{}\">", self.fonts.len()));
        for f in &self.fonts {
            out.push_str(f);
        }
        out.push_str("</fonts>");
        out.push_str(&format!("<fills count=\"{}\">", self.fills.len()));
        for f in &self.fills {
            out.push_str(f);
        }
        out.push_str("</fills>");
        out.push_str(&format!("<borders count=\"{}\">", self.borders.len()));
        for b in &self.borders {
            out.push_str(b);
        }
        out.push_str("</borders>");
        out.push_str("<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>");
        out.push_str(&format!("<cellXfs count=\"{}\">", self.xfs.len()));
        for xf in &self.xfs {
            out.push_str(xf);
        }
        out.push_str("</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>");
        out
    }
}

fn protection_element_xml(tag: &str, prot: &Map<String, Value>) -> String {
    let mut out = format!("<{tag}");
    for (k, v) in prot {
        if let Some(s) = v.as_str() {
            out.push_str(&format!(" {k}=\"{}\"", escape_xml(s)));
        }
    }
    out.push_str("/>");
    out
}

fn filter_xml(filter: &Map<String, Value>) -> Option<String> {
    let range_str = filter.get("range").and_then(Value::as_str)?;
    let (_, c1, _, _) = parse_a1_range(range_str)?;
    let mut cols: Vec<(usize, &Map<String, Value>)> = filter
        .get("columns")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(letters, v)| {
                    let ci = col_letters_to_index(letters)?;
                    let offset = ci.checked_sub(c1)?;
                    Some((offset, v.as_object()?))
                })
                .collect()
        })
        .unwrap_or_default();
    cols.sort_by_key(|&(off, _)| off);

    let mut out = format!("<autoFilter ref=\"{}\">", escape_xml(range_str));
    for (offset, col) in cols {
        out.push_str(&format!("<filterColumn colId=\"{offset}\">"));
        if let Some(values) = col.get("values").and_then(Value::as_array) {
            let blank = col.get("blank").and_then(Value::as_bool) == Some(true);
            out.push_str(if blank {
                "<filters blank=\"1\">"
            } else {
                "<filters>"
            });
            for v in values {
                if let Some(s) = v.as_str() {
                    out.push_str(&format!("<filter val=\"{}\"/>", escape_xml(s)));
                }
            }
            out.push_str("</filters>");
        } else if let Some(rules) = col.get("rules").and_then(Value::as_array) {
            let and_flag = col.get("and").and_then(Value::as_bool) == Some(true);
            out.push_str(if and_flag {
                "<customFilters and=\"1\">"
            } else {
                "<customFilters>"
            });
            for r in rules {
                if let Some(ro) = r.as_object()
                    && let Some(op) = ro.get("op").and_then(Value::as_str)
                    && let Some(rv) = ro.get("value")
                {
                    let op_name = match op {
                        "=" => "equal",
                        "!=" => "notEqual",
                        ">" => "greaterThan",
                        ">=" => "greaterThanOrEqual",
                        "<" => "lessThan",
                        "<=" => "lessThanOrEqual",
                        _ => continue,
                    };
                    let val_s = match rv {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                        _ => String::new(),
                    };
                    out.push_str(&format!(
                        "<customFilter operator=\"{op_name}\" val=\"{}\"/>",
                        escape_xml(&val_s)
                    ));
                }
            }
            out.push_str("</customFilters>");
        }
        out.push_str("</filterColumn>");
    }
    out.push_str("</autoFilter>");
    Some(out)
}

fn ref_of_sheet_range(sheet_name: &str, range: (usize, usize, usize, usize)) -> String {
    let cell = |r: usize, c: usize| format!("${}${}", col_index_to_letters(c), r + 1);
    let from = cell(range.0, range.1);
    let to = cell(range.2, range.3);
    let escaped = sheet_name.replace('\'', "''");
    if from == to {
        format!("'{escaped}'!{from}")
    } else {
        format!("'{escaped}'!{from}:{to}")
    }
}

fn str_ref_xml(formula: &str, values: &[String]) -> String {
    let mut out = format!(
        "<c:strRef><c:f>{}</c:f><c:strCache><c:ptCount val=\"{}\"/>",
        escape_xml(formula),
        values.len()
    );
    for (i, v) in values.iter().enumerate() {
        out.push_str(&format!(
            "<c:pt idx=\"{i}\"><c:v>{}</c:v></c:pt>",
            escape_xml(v)
        ));
    }
    out.push_str("</c:strCache></c:strRef>");
    out
}

fn num_ref_xml(formula: &str, values: &[Option<f64>]) -> String {
    let mut out = format!(
        "<c:numRef><c:f>{}</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val=\"{}\"/>",
        escape_xml(formula),
        values.len()
    );
    for (i, v) in values.iter().enumerate() {
        if let Some(n) = v {
            out.push_str(&format!("<c:pt idx=\"{i}\"><c:v>{n}</c:v></c:pt>"));
        }
    }
    out.push_str("</c:numCache></c:numRef>");
    out
}

fn chart_xml_out(
    sheet_name: &str,
    cells: &BTreeMap<(usize, usize), OutCell>,
    chart: &Map<String, Value>,
) -> Option<String> {
    let chart_type = chart.get("type").and_then(Value::as_str)?;
    let data = chart
        .get("data")
        .and_then(Value::as_str)
        .and_then(parse_a1_range)?;
    let by_rows = chart.get("by").and_then(Value::as_str) == Some("rows");
    let (cats_range, series_parts) = chart_parts_ranges(data, by_rows)?;

    let text_at = |r: usize, c: usize| -> String {
        match cells.get(&(r, c)).map(|oc| &oc.value) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Bool(b)) => if *b { "true" } else { "false" }.to_owned(),
            _ => String::new(),
        }
    };
    let num_at = |r: usize, c: usize| -> Option<f64> {
        match cells.get(&(r, c)).map(|oc| &oc.value) {
            Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            Some(Value::String(s)) if !s.trim().is_empty() => {
                s.trim().parse::<f64>().ok().filter(|f| f.is_finite())
            }
            _ => None,
        }
    };

    let mut categories = Vec::new();
    for r in cats_range.0..=cats_range.2 {
        for c in cats_range.1..=cats_range.3 {
            categories.push(text_at(r, c));
        }
    }

    let is_pie = chart_type == "pie";
    let take_series = if is_pie { 1 } else { series_parts.len() };
    let mut series_xml = String::new();
    for (i, &(name_at, val_range)) in series_parts.iter().take(take_series).enumerate() {
        let mut sname = text_at(name_at.0, name_at.1);
        if sname.is_empty() {
            sname = format!("Series {}", i + 1);
        }
        let mut vals = Vec::new();
        for r in val_range.0..=val_range.2 {
            for c in val_range.1..=val_range.3 {
                vals.push(num_at(r, c));
            }
        }
        let tx = str_ref_xml(
            &ref_of_sheet_range(sheet_name, (name_at.0, name_at.1, name_at.0, name_at.1)),
            &[sname],
        );
        let cat = str_ref_xml(&ref_of_sheet_range(sheet_name, cats_range), &categories);
        let val = num_ref_xml(&ref_of_sheet_range(sheet_name, val_range), &vals);
        let invert = if matches!(chart_type, "column" | "bar") {
            "<c:invertIfNegative val=\"0\"/>"
        } else {
            ""
        };
        let marker = if chart_type == "line" {
            "<c:marker><c:symbol val=\"none\"/></c:marker>"
        } else {
            ""
        };
        let tail = if chart_type == "line" {
            "<c:smooth val=\"0\"/>"
        } else {
            ""
        };
        series_xml.push_str(&format!(
            "<c:ser><c:idx val=\"{i}\"/><c:order val=\"{i}\"/><c:tx>{tx}</c:tx>{invert}{marker}<c:cat>{cat}</c:cat><c:val>{val}</c:val>{tail}</c:ser>"
        ));
    }

    let axes_ids = "<c:axId val=\"500000001\"/><c:axId val=\"500000002\"/>";
    let axes_def = |flat: bool| -> String {
        let (cat_pos, val_pos) = if flat { ("l", "b") } else { ("b", "l") };
        format!(
            "<c:catAx><c:axId val=\"500000001\"/><c:scaling><c:orientation val=\"minMax\"/></c:scaling><c:delete val=\"0\"/><c:axPos val=\"{cat_pos}\"/><c:numFmt formatCode=\"General\" sourceLinked=\"1\"/><c:tickLblPos val=\"nextTo\"/><c:crossAx val=\"500000002\"/><c:crosses val=\"autoZero\"/><c:auto val=\"1\"/><c:lblAlgn val=\"ctr\"/><c:lblOffset val=\"100\"/></c:catAx><c:valAx><c:axId val=\"500000002\"/><c:scaling><c:orientation val=\"minMax\"/></c:scaling><c:delete val=\"0\"/><c:axPos val=\"{val_pos}\"/><c:majorGridlines/><c:numFmt formatCode=\"General\" sourceLinked=\"1\"/><c:tickLblPos val=\"nextTo\"/><c:crossAx val=\"500000001\"/><c:crosses val=\"autoZero\"/><c:crossBetween val=\"between\"/></c:valAx>"
        )
    };
    let plot = match chart_type {
        "column" | "bar" => format!(
            "<c:barChart><c:barDir val=\"{}\"/><c:grouping val=\"clustered\"/><c:varyColors val=\"0\"/>{series_xml}<c:gapWidth val=\"150\"/>{axes_ids}</c:barChart>{}",
            if chart_type == "bar" { "bar" } else { "col" },
            axes_def(chart_type == "bar")
        ),
        "line" => format!(
            "<c:lineChart><c:grouping val=\"standard\"/><c:varyColors val=\"0\"/>{series_xml}<c:marker val=\"1\"/>{axes_ids}</c:lineChart>{}",
            axes_def(false)
        ),
        "area" => format!(
            "<c:areaChart><c:grouping val=\"standard\"/><c:varyColors val=\"0\"/>{series_xml}{axes_ids}</c:areaChart>{}",
            axes_def(false)
        ),
        "pie" => format!(
            "<c:pieChart><c:varyColors val=\"1\"/>{series_xml}<c:firstSliceAng val=\"0\"/></c:pieChart>"
        ),
        _ => return None,
    };

    let title_xml = if let Some(t) = chart
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        format!(
            "<c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val=\"0\"/></c:title><c:autoTitleDeleted val=\"0\"/>",
            escape_xml(t)
        )
    } else {
        "<c:autoTitleDeleted val=\"1\"/>".to_owned()
    };
    let show_legend = chart
        .get("legend")
        .and_then(Value::as_bool)
        .unwrap_or(is_pie || series_parts.len() > 1);
    let legend_xml = if show_legend {
        "<c:legend><c:legendPos val=\"r\"/><c:overlay val=\"0\"/></c:legend>"
    } else {
        ""
    };
    let plot_vis = if chart.get("hiddenCells").and_then(Value::as_bool) == Some(true) {
        "0"
    } else {
        "1"
    };
    Some(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"{REL_NS}\"><c:roundedCorners val=\"0\"/><c:chart>{title_xml}<c:plotArea><c:layout/>{plot}</c:plotArea>{legend_xml}<c:plotVisOnly val=\"{plot_vis}\"/><c:dispBlanksAs val=\"gap\"/></c:chart></c:chartSpace>"
    ))
}

fn walk_anchor_span(from: usize, length: f64, size_at: impl Fn(usize) -> f64) -> (usize, f64) {
    let mut at = from;
    let mut left = length;
    let limit = from + 10_000;
    while at < limit {
        let step = size_at(at).max(1.0);
        if left < step {
            break;
        }
        left -= step;
        at += 1;
    }
    (at, left)
}

fn chart_anchor_xml(
    sheet: &Map<String, Value>,
    chart: &Map<String, Value>,
    id: usize,
    rel_id: &str,
) -> String {
    let (from_r, from_c) = chart
        .get("at")
        .and_then(Value::as_str)
        .and_then(parse_a1_cell)
        .unwrap_or((0, 0));
    let w = chart
        .get("width")
        .and_then(Value::as_f64)
        .unwrap_or(CHART_WIDTH);
    let h = chart
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(CHART_HEIGHT);
    let (to_c, col_off) = walk_anchor_span(from_c, w, |c| column_px(sheet, c));
    let (to_r, row_off) = walk_anchor_span(from_r, h, |r| row_px(sheet, r));
    let default_name = format!("Chart {id}");
    let name = escape_xml(
        chart
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_name),
    );
    format!(
        "<xdr:twoCellAnchor editAs=\"oneCell\"><xdr:from><xdr:col>{from_c}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{from_r}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>{to_c}</xdr:col><xdr:colOff>{}</xdr:colOff><xdr:row>{to_r}</xdr:row><xdr:rowOff>{}</xdr:rowOff></xdr:to><xdr:graphicFrame macro=\"\"><xdr:nvGraphicFramePr><xdr:cNvPr id=\"{}\" name=\"{name}\"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/></xdr:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"><c:chart xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:r=\"{REL_NS}\" r:id=\"{rel_id}\"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:twoCellAnchor>",
        (col_off * EMU_PER_PX).round() as i64,
        (row_off * EMU_PER_PX).round() as i64,
        id + 1,
    )
}

/// Writes a validated `workbook.json` value as a complete OOXML `.xlsx` archive.
pub(crate) fn write_xlsx_workbook(
    title: &str,
    workbook: &Value,
    max_bytes: usize,
) -> Result<Vec<u8>, OfficeError> {
    let book = with_excel_names(workbook);
    let sheets = book
        .get("sheets")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
        .ok_or(OfficeError::Invalid)?;

    let mut style_writer = StyleWriter::new();
    let mut shared_strings: Vec<String> = Vec::new();
    let mut ss_index: HashMap<String, usize> = HashMap::new();
    let mut intern_string = |s: &str| -> usize {
        if let Some(&idx) = ss_index.get(s) {
            idx
        } else {
            let idx = shared_strings.len();
            shared_strings.push(s.to_owned());
            ss_index.insert(s.to_owned(), idx);
            idx
        }
    };

    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut content_overrides: Vec<(String, String)> = Vec::new();
    let mut wb_rels = Vec::new();
    let mut wb_sheets_xml = String::new();
    let mut drawing_counter = 0usize;
    let mut chart_counter = 0usize;

    for (idx, sheet_val) in sheets.iter().enumerate() {
        let sheet = sheet_val.as_object().ok_or(OfficeError::Invalid)?;
        let sheet_name = sheet
            .get("name")
            .and_then(Value::as_str)
            .ok_or(OfficeError::Invalid)?;
        let sheet_num = idx + 1;
        let sheet_part = format!("xl/worksheets/sheet{sheet_num}.xml");
        let rid = format!("rId{sheet_num}");
        let state_attr = match sheet.get("hidden") {
            Some(Value::String(s)) if s == "very" => " state=\"veryHidden\"",
            Some(Value::Bool(true)) => " state=\"hidden\"",
            _ => "",
        };
        wb_sheets_xml.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{sheet_num}\"{state_attr} r:id=\"{rid}\"/>",
            escape_xml(sheet_name)
        ));
        wb_rels.push((
            rid,
            format!("{REL_NS}/worksheet"),
            format!("worksheets/sheet{sheet_num}.xml"),
        ));
        content_overrides.push((
            format!("/{sheet_part}"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml".to_owned(),
        ));

        let resolved = resolve_out_cells(&book, sheet);
        let filtered = filtered_rows_for_sheet(&book, sheet);
        let manual_row_spans = hidden_spans(sheet, true);
        let hidden_col_spans = hidden_spans(sheet, false);
        let end_hidden = hidden_to_end(sheet);

        let is_row_hidden = |r: usize| -> bool {
            filtered.contains(&r) || manual_row_spans.iter().any(|&(a, b)| r >= a && r <= b)
        };

        let mut ws = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"{MAIN_NS}\" xmlns:r=\"{REL_NS}\">"
        );

        let active_tab = shown_sheet_index(sheets, 0);
        let tab_sel = if idx == active_tab {
            " tabSelected=\"1\""
        } else {
            ""
        };
        let fz_rows = sheet
            .get("freeze")
            .and_then(|f| f.get("rows"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let fz_cols = sheet
            .get("freeze")
            .and_then(|f| f.get("columns"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        if fz_rows > 0 || fz_cols > 0 {
            let top_left = format!("{}{}", col_index_to_letters(fz_cols), fz_rows + 1);
            let active_pane = if fz_rows > 0 && fz_cols > 0 {
                "bottomRight"
            } else if fz_rows > 0 {
                "bottomLeft"
            } else {
                "topRight"
            };
            let mut pane = String::from("<pane");
            if fz_cols > 0 {
                pane.push_str(&format!(" xSplit=\"{fz_cols}\""));
            }
            if fz_rows > 0 {
                pane.push_str(&format!(" ySplit=\"{fz_rows}\""));
            }
            pane.push_str(&format!(
                " topLeftCell=\"{top_left}\" activePane=\"{active_pane}\" state=\"frozen\"/>"
            ));
            ws.push_str(&format!(
                "<sheetViews><sheetView{tab_sel} workbookViewId=\"0\">{pane}</sheetView></sheetViews>"
            ));
        } else if idx == active_tab {
            ws.push_str(
                "<sheetViews><sheetView tabSelected=\"1\" workbookViewId=\"0\"/></sheetViews>",
            );
        }

        if end_hidden.is_some() {
            ws.push_str("<sheetFormatPr defaultRowHeight=\"15\" zeroHeight=\"1\"/>");
        } else {
            ws.push_str("<sheetFormatPr defaultRowHeight=\"15\"/>");
        }

        // Columns: explicit widths + hidden columns.
        let mut col_defs: BTreeMap<usize, (Option<f64>, bool)> = BTreeMap::new();
        if let Some(cols_map) = sheet.get("columns").and_then(Value::as_object) {
            for (letters, px_val) in cols_map {
                if let (Some(ci), Some(px)) = (col_letters_to_index(letters), px_val.as_f64()) {
                    col_defs.entry(ci).or_insert((None, false)).0 = Some(width_of_px(px));
                }
            }
        }
        for &(from, to) in &hidden_col_spans {
            if from == to || (to - from) < 256 {
                for ci in from..=to {
                    col_defs.entry(ci).or_insert((None, false)).1 = true;
                }
            }
        }
        let wide_hidden_spans: Vec<(usize, usize)> = hidden_col_spans
            .iter()
            .copied()
            .filter(|&(from, to)| to - from >= 256)
            .collect();
        if !col_defs.is_empty() || !wide_hidden_spans.is_empty() {
            ws.push_str("<cols>");
            for (ci, (w_opt, hidden)) in col_defs {
                let n = ci + 1;
                let w = w_opt.unwrap_or(8.43);
                let cw = if w_opt.is_some() {
                    " customWidth=\"1\""
                } else {
                    ""
                };
                let hd = if hidden { " hidden=\"1\"" } else { "" };
                ws.push_str(&format!(
                    "<col min=\"{n}\" max=\"{n}\" width=\"{w:.4}\"{cw}{hd}/>"
                ));
            }
            for (from, to) in wide_hidden_spans {
                ws.push_str(&format!(
                    "<col min=\"{}\" max=\"{}\" width=\"8.43\" hidden=\"1\"/>",
                    from + 1,
                    to + 1
                ));
            }
            ws.push_str("</cols>");
        }

        // Rows & cells grouped by row index.
        let mut by_row: BTreeMap<usize, Vec<(usize, &OutCell)>> = BTreeMap::new();
        for (&(r, c), cell) in &resolved {
            by_row.entry(r).or_default().push((c, cell));
        }
        let mut row_heights_map: HashMap<usize, f64> = HashMap::new();
        if let Some(rm) = sheet.get("rows").and_then(Value::as_object) {
            for (k, v) in rm {
                if let (Ok(rn), Some(px)) = (k.parse::<usize>(), v.as_f64())
                    && rn >= 1
                {
                    row_heights_map.insert(rn - 1, height_of_px(px));
                    by_row.entry(rn - 1).or_default();
                }
            }
        }
        let max_cell_row = by_row.keys().next_back().copied().unwrap_or(0);
        let last_hidden_row = manual_row_spans
            .iter()
            .filter(|&&(a, _)| a < SHEET_MAX_ROWS)
            .map(|&(_, b)| b.min(SHEET_MAX_ROWS - 1))
            .max()
            .unwrap_or(0);
        let max_filtered_row = filtered.iter().copied().max().unwrap_or(0);
        let hidden_until = if let Some(end) = end_hidden {
            end
        } else if !manual_row_spans.is_empty() {
            last_hidden_row + 1
        } else {
            0
        };
        let emit_until = hidden_until
            .max(if !by_row.is_empty() {
                max_cell_row + 1
            } else {
                0
            })
            .max(if !filtered.is_empty() {
                max_filtered_row + 1
            } else {
                0
            });
        for r in 0..emit_until.min(SHEET_MAX_ROWS) {
            if is_row_hidden(r) || end_hidden.is_some() {
                by_row.entry(r).or_default();
            }
        }

        ws.push_str("<sheetData>");
        for (r, row_cells) in by_row {
            let hidden = is_row_hidden(r);
            let ht = row_heights_map.get(&r).copied();
            if row_cells.is_empty() && !hidden && ht.is_none() && end_hidden.is_none() {
                continue;
            }
            ws.push_str(&format!("<row r=\"{}\"", r + 1));
            if let Some(h) = ht {
                ws.push_str(&format!(" ht=\"{h:.2}\" customHeight=\"1\""));
            } else if row_cells.is_empty() {
                ws.push_str(&format!(" ht=\"{:.2}\"", height_of_px(EXCEL_ROW_PX)));
            }
            if hidden {
                ws.push_str(" hidden=\"1\"");
            }
            if row_cells.is_empty() {
                ws.push_str("/>");
                continue;
            }
            ws.push('>');
            for (c, cell) in row_cells {
                let addr = format!("{}{}", col_index_to_letters(c), r + 1);
                let s_idx = style_writer.intern_style(&cell.style);
                let s_attr = if s_idx > 0 {
                    format!(" s=\"{s_idx}\"")
                } else {
                    String::new()
                };
                if let Some(ref f) = cell.formula {
                    let f_body = escape_xml(f.strip_prefix('=').unwrap_or(f));
                    let (t_attr, v_xml) = if cell.error {
                        let s = cell.value.as_str().unwrap_or("#VALUE!");
                        (" t=\"e\"", format!("<v>{}</v>", escape_xml(s)))
                    } else {
                        match &cell.value {
                            Value::Null => ("", String::new()),
                            Value::Bool(b) => {
                                (" t=\"b\"", format!("<v>{}</v>", if *b { "1" } else { "0" }))
                            }
                            Value::Number(n) => ("", format!("<v>{n}</v>")),
                            Value::String(s) => (" t=\"str\"", format!("<v>{}</v>", escape_xml(s))),
                            _ => ("", String::new()),
                        }
                    };
                    ws.push_str(&format!(
                        "<c r=\"{addr}\"{s_attr}{t_attr}><f>{f_body}</f>{v_xml}</c>"
                    ));
                } else if cell.error {
                    let s = cell.value.as_str().unwrap_or("#VALUE!");
                    ws.push_str(&format!(
                        "<c r=\"{addr}\"{s_attr} t=\"e\"><v>{}</v></c>",
                        escape_xml(s)
                    ));
                } else {
                    match &cell.value {
                        Value::Null => {
                            ws.push_str(&format!("<c r=\"{addr}\"{s_attr}/>"));
                        }
                        Value::Bool(b) => {
                            ws.push_str(&format!(
                                "<c r=\"{addr}\"{s_attr} t=\"b\"><v>{}</v></c>",
                                if *b { "1" } else { "0" }
                            ));
                        }
                        Value::Number(n) => {
                            ws.push_str(&format!("<c r=\"{addr}\"{s_attr}><v>{n}</v></c>"));
                        }
                        Value::String(s) => {
                            let ssi = intern_string(s);
                            ws.push_str(&format!(
                                "<c r=\"{addr}\"{s_attr} t=\"s\"><v>{ssi}</v></c>"
                            ));
                        }
                        _ => {
                            ws.push_str(&format!("<c r=\"{addr}\"{s_attr}/>"));
                        }
                    }
                }
            }
            ws.push_str("</row>");
        }
        ws.push_str("</sheetData>");

        if let Some(prot) = sheet.get("protection").and_then(Value::as_object) {
            ws.push_str(&protection_element_xml("sheetProtection", prot));
        }
        if let Some(flt) = sheet.get("filter").and_then(Value::as_object)
            && let Some(fxml) = filter_xml(flt)
        {
            ws.push_str(&fxml);
        }
        if let Some(merges) = sheet.get("merges").and_then(Value::as_array)
            && !merges.is_empty()
        {
            ws.push_str(&format!("<mergeCells count=\"{}\">", merges.len()));
            for m in merges {
                if let Some(ms) = m.as_str() {
                    ws.push_str(&format!("<mergeCell ref=\"{}\"/>", escape_xml(ms)));
                }
            }
            ws.push_str("</mergeCells>");
        }

        if let Some(charts) = sheet.get("charts").and_then(Value::as_array) {
            let mut built_charts = Vec::new();
            for ch in charts {
                if let Some(co) = ch.as_object()
                    && let Some(cxml) = chart_xml_out(sheet_name, &resolved, co)
                {
                    built_charts.push((co, cxml));
                }
            }
            if !built_charts.is_empty() {
                drawing_counter += 1;
                let drawing_part = format!("xl/drawings/drawing{drawing_counter}.xml");
                let mut anchors = String::new();
                let mut draw_rels =
                    String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
                draw_rels.push_str(&format!("<Relationships xmlns=\"{PKG_REL_NS}\">"));
                for (i, (co, cxml)) in built_charts.into_iter().enumerate() {
                    chart_counter += 1;
                    let chart_part = format!("xl/charts/chart{chart_counter}.xml");
                    parts.push((chart_part.clone(), cxml.into_bytes()));
                    content_overrides.push((format!("/{chart_part}"), CHART_TYPE.to_owned()));
                    let crid = format!("rId{}", i + 1);
                    anchors.push_str(&chart_anchor_xml(sheet, co, i + 1, &crid));
                    draw_rels.push_str(&format!(
                        "<Relationship Id=\"{crid}\" Type=\"{REL_NS}/chart\" Target=\"../charts/chart{chart_counter}.xml\"/>"
                    ));
                }
                draw_rels.push_str("</Relationships>");
                let drawing_xml = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">{anchors}</xdr:wsDr>"
                );
                parts.push((drawing_part.clone(), drawing_xml.into_bytes()));
                parts.push((rels_path(&drawing_part), draw_rels.into_bytes()));
                content_overrides.push((format!("/{drawing_part}"), DRAWING_TYPE.to_owned()));

                let ws_rels_xml = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/drawing\" Target=\"../drawings/drawing{drawing_counter}.xml\"/></Relationships>"
                );
                parts.push((rels_path(&sheet_part), ws_rels_xml.into_bytes()));
                ws.push_str("<drawing r:id=\"rId1\"/>");
            }
        }

        ws.push_str("</worksheet>");
        parts.push((sheet_part, ws.into_bytes()));
    }

    let styles_rid = format!("rId{}", sheets.len() + 1);
    wb_rels.push((
        styles_rid,
        format!("{REL_NS}/styles"),
        "styles.xml".to_owned(),
    ));
    let ss_rid = format!("rId{}", sheets.len() + 2);
    wb_rels.push((
        ss_rid,
        format!("{REL_NS}/sharedStrings"),
        "sharedStrings.xml".to_owned(),
    ));

    let active_tab = shown_sheet_index(sheets, 0);
    let book_prot_xml = book
        .get("protection")
        .and_then(Value::as_object)
        .map(|p| protection_element_xml("workbookProtection", p))
        .unwrap_or_default();
    let wb_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{REL_NS}\">{book_prot_xml}<bookViews><workbookView activeTab=\"{active_tab}\"/></bookViews><sheets>{wb_sheets_xml}</sheets><calcPr calcId=\"191029\" fullCalcOnLoad=\"1\"/></workbook>"
    );
    parts.push(("xl/workbook.xml".to_owned(), wb_xml.into_bytes()));

    let mut wb_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\">"
    );
    for (id, rtype, target) in wb_rels {
        wb_rels_xml.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{rtype}\" Target=\"{target}\"/>"
        ));
    }
    wb_rels_xml.push_str("</Relationships>");
    parts.push((
        "xl/_rels/workbook.xml.rels".to_owned(),
        wb_rels_xml.into_bytes(),
    ));

    parts.push((
        "xl/styles.xml".to_owned(),
        style_writer.to_xml().into_bytes(),
    ));

    let mut ss_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<sst xmlns=\"{MAIN_NS}\" count=\"{}\" uniqueCount=\"{}\">",
        shared_strings.len(),
        shared_strings.len()
    );
    for s in &shared_strings {
        let preserve = s.starts_with(' ') || s.ends_with(' ') || s.contains('\n');
        let space_attr = if preserve {
            " xml:space=\"preserve\""
        } else {
            ""
        };
        ss_xml.push_str(&format!("<si><t{space_attr}>{}</t></si>", escape_xml(s)));
    }
    ss_xml.push_str("</sst>");
    parts.push(("xl/sharedStrings.xml".to_owned(), ss_xml.into_bytes()));

    let doc_title = book
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(title);
    let core_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:creator>Oinas</dc:creator></cp:coreProperties>",
        escape_xml(doc_title)
    );
    parts.push(("docProps/core.xml".to_owned(), core_xml.into_bytes()));

    let root_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"{PKG_REL_NS}\"><Relationship Id=\"rId1\" Type=\"{REL_NS}/officeDocument\" Target=\"xl/workbook.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>"
    );
    parts.push(("_rels/.rels".to_owned(), root_rels.into_bytes()));

    let mut ct = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/><Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>",
    );
    for (part_name, ctype) in content_overrides {
        ct.push_str(&format!(
            "<Override PartName=\"{part_name}\" ContentType=\"{ctype}\"/>"
        ));
    }
    ct.push_str("</Types>");
    parts.push(("[Content_Types].xml".to_owned(), ct.into_bytes()));

    let refs: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    write_zip(&refs, max_bytes).map_err(map_archive_err)
}
