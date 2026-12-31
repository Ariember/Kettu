use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::parse::safe_i64;
use super::types::*;

pub(crate) const SHEET_MAX_SHEETS: usize = 64;
pub(crate) const SHEET_MAX_NAME: usize = 31;
pub(crate) const SHEET_MAX_ROWS: usize = 10_000;
pub(crate) const SHEET_MAX_COLS: usize = 256;
pub(crate) const SHEET_MAX_CELLS: usize = 200_000;
pub(crate) const SHEET_MAX_TEXT: usize = 32_767;
const SHEET_MAX_FORMULA: usize = 8_192;
const SHEET_MAX_MERGES: usize = 2_000;
const SHEET_MAX_FORMATS: usize = 500;
const SHEET_MAX_STYLES: usize = 1_000;
const SHEET_MAX_STYLE_NAME: usize = 40;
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

const EXCEL_LAST_ROW: usize = 1_048_575;
const EXCEL_LAST_COL: usize = 16_383;

const SLIDE_MAX_SLIDES: usize = 200;
const SLIDE_MAX_TITLE: usize = 200;
const SLIDE_MAX_TEXT: usize = 1_500;
const SLIDE_MAX_BULLET: usize = 500;
const SLIDE_MAX_BULLETS: usize = 12;
const SLIDE_MAX_SUB_BULLETS: usize = 8;
const SLIDE_MAX_STATS: usize = 4;
const SLIDE_MAX_COLS: usize = 8;
const SLIDE_MAX_ROWS: usize = 20;
const SLIDE_MAX_CELL: usize = 300;
const SLIDE_MAX_NOTES: usize = 5_000;
const SLIDE_MAX_ELEMENTS: usize = 60;
const SLIDE_MAX_ELEMENT_TEXT: usize = 3_000;
const SLIDE_MAX_TABLE_ROWS: usize = 30;
const SLIDE_MAX_TABLE_COLS: usize = 12;
const SLIDE_MAX_BOX_PX: f64 = 5_000.0;
const SLIDE_MIN_SIZE: f64 = 4.0;
const SLIDE_MAX_SIZE: f64 = 400.0;
const MAX_EMBEDDED_DIAGRAMS: usize = 20;

const DIAGRAM_MAX_FILE_U16: usize = 1_000_000;
const DIAGRAM_MAX_PAGES: usize = 30;
const DIAGRAM_MAX_NODES_PAGE: usize = 300;
const DIAGRAM_MAX_EDGES_PAGE: usize = 600;
const DIAGRAM_MAX_ALL_NODES: usize = 1_500;
const DIAGRAM_MAX_ALL_EDGES: usize = 3_000;
const DIAGRAM_MAX_TITLE: usize = 200;
const DIAGRAM_MAX_NAME: usize = 120;
const DIAGRAM_MAX_TEXT: usize = 400;
const DIAGRAM_MAX_NOTE: usize = 2_000;
const DIAGRAM_MAX_LABEL: usize = 120;
const DIAGRAM_MAX_PLACE: f64 = 200_000.0;
const DIAGRAM_MIN_SIZE: f64 = 16.0;
const DIAGRAM_MAX_SIZE: f64 = 100_000.0;

const CANVAS_MAX_CANVASES: usize = 50;
const CANVAS_MAX_PAGES: usize = 500;
const CANVAS_MAX_NOTES: usize = 5_000;
const CANVAS_MAX_PEN_NUMBERS: usize = 30_000;
const CANVAS_MAX_CHARS: usize = 5 * 1024 * 1024;
const CANVAS_NAME_CHARS: usize = 120;
const CANVAS_NOTE_TEXT_CHARS: usize = 4_000;
const CANVAS_PAGE_MIN: f64 = 64.0;
const CANVAS_PAGE_MAX: f64 = 8_000.0;
const CANVAS_COORD_MAX: f64 = 1_000_000.0;

const BORDER_STYLES: &[&str] = &["thin", "medium", "thick", "dashed", "dotted", "double"];
const BORDER_SIDES: &[&str] = &["top", "right", "bottom", "left"];
const SHEET_STYLE_FIELDS: &[&str] = &[
    "bold",
    "italic",
    "underline",
    "strike",
    "color",
    "fill",
    "size",
    "font",
    "align",
    "valign",
    "wrap",
    "format",
    "border",
    "unlocked",
    "hideFormula",
];
const FILTER_OPERATORS: &[&str] = &["=", "!=", ">", ">=", "<", "<="];
const CHART_TYPES: &[&str] = &["column", "bar", "line", "area", "pie"];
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

pub(crate) fn col_index_to_letters(index: usize) -> String {
    let mut n = index + 1;
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    out
}

pub(crate) fn col_letters_to_index(letters: &str) -> Option<usize> {
    let b = letters.as_bytes();
    if b.is_empty() || b.len() > 3 || !b.iter().all(u8::is_ascii_uppercase) {
        return None;
    }
    let mut n = 0usize;
    for &ch in b {
        n = n * 26 + usize::from(ch - b'A' + 1);
    }
    Some(n - 1)
}

pub(crate) fn parse_a1_cell(address: &str) -> Option<(usize, usize)> {
    let upper = address.trim().to_ascii_uppercase();
    let s = upper.strip_prefix('$').unwrap_or(&upper);
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_uppercase() {
        i += 1;
    }
    if i == 0 || i > 3 {
        return None;
    }
    let col = col_letters_to_index(&s[..i])?;
    let mut rest = &s[i..];
    if let Some(stripped) = rest.strip_prefix('$') {
        rest = stripped;
    }
    if rest.is_empty()
        || rest.len() > 7
        || rest.starts_with('0')
        || !rest.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let row: usize = rest.parse().ok()?;
    if row == 0 {
        return None;
    }
    Some((row - 1, col))
}

pub(crate) fn parse_a1_range(text: &str) -> Option<(usize, usize, usize, usize)> {
    let mut parts = text.split(':');
    let first = parts.next()?;
    let second = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let (r1, c1) = parse_a1_cell(first)?;
    let (r2, c2) = match second {
        Some(s) => parse_a1_cell(s)?,
        None => (r1, c1),
    };
    Some((r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)))
}

fn row_index_text(text: &str) -> Option<usize> {
    if text.is_empty()
        || text.len() > 7
        || text.starts_with('0')
        || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let n: usize = text.parse().ok()?;
    n.checked_sub(1)
}

pub(crate) fn parse_line_span(kind_rows: bool, text: &str) -> Option<(usize, usize)> {
    let mut parts = text.split(':');
    let first = parts.next()?;
    let last = parts.next().unwrap_or(first);
    if parts.next().is_some() {
        return None;
    }
    let (from, to, end) = if kind_rows {
        (
            row_index_text(first)?,
            row_index_text(last)?,
            EXCEL_LAST_ROW,
        )
    } else {
        (
            col_letters_to_index(first)?,
            col_letters_to_index(last)?,
            EXCEL_LAST_COL,
        )
    };
    if to < from || to > end {
        return None;
    }
    Some((from, to))
}

pub(crate) fn is_valid_sheet_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= SHEET_MAX_NAME
        && !name
            .chars()
            .any(|c| matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\'))
        && !name.starts_with('\'')
        && !name.ends_with('\'')
}

fn check_fields(obj: &Map<String, Value>, allowed: &[&str]) -> bool {
    obj.keys().all(|k| allowed.contains(&k.as_str()))
}

fn is_hex_3_or_6(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('#') else {
        return false;
    };
    (rest.len() == 3 || rest.len() == 6) && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_hex_6(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('#') else {
        return false;
    };
    rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_protection(val: &Value, allowed: &[&str]) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    obj.iter().all(|(k, v)| {
        allowed.contains(&k.as_str())
            && v.as_str().is_some_and(|s| {
                s.len() <= 1_000
                    && s.bytes().all(|b| {
                        b.is_ascii_alphanumeric()
                            || matches!(b, b'_' | b'+' | b'/' | b'=' | b'.' | b' ' | b'-')
                    })
            })
    })
}

fn check_sheet_style(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if !check_fields(obj, SHEET_STYLE_FIELDS) {
        return false;
    }
    for key in [
        "bold",
        "italic",
        "underline",
        "strike",
        "wrap",
        "unlocked",
        "hideFormula",
    ] {
        if let Some(v) = obj.get(key)
            && !v.is_boolean()
        {
            return false;
        }
    }
    for key in ["color", "fill"] {
        if let Some(v) = obj.get(key)
            && !v.as_str().is_some_and(is_hex_3_or_6)
        {
            return false;
        }
    }
    if let Some(v) = obj.get("size")
        && !v
            .as_f64()
            .is_some_and(|n| n.is_finite() && (1.0..=SHEET_MAX_FONT_SIZE).contains(&n))
    {
        return false;
    }
    if let Some(v) = obj.get("font")
        && !v
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && utf16_len(s) <= SHEET_MAX_FONT)
    {
        return false;
    }
    if let Some(v) = obj.get("align")
        && !matches!(v.as_str(), Some("left" | "center" | "right"))
    {
        return false;
    }
    if let Some(v) = obj.get("valign")
        && !matches!(v.as_str(), Some("top" | "middle" | "bottom"))
    {
        return false;
    }
    if let Some(v) = obj.get("format")
        && !v
            .as_str()
            .is_some_and(|s| !s.is_empty() && utf16_len(s) <= SHEET_MAX_NUMBER_FORMAT)
    {
        return false;
    }
    if let Some(border_val) = obj.get("border") {
        let Some(border) = border_val.as_object() else {
            return false;
        };
        if !check_fields(border, BORDER_SIDES) {
            return false;
        }
        for side in BORDER_SIDES {
            if let Some(line_val) = border.get(*side) {
                let Some(line) = line_val.as_object() else {
                    return false;
                };
                if !check_fields(line, &["style", "color"]) {
                    return false;
                }
                if !line
                    .get("style")
                    .and_then(Value::as_str)
                    .is_some_and(|s| BORDER_STYLES.contains(&s))
                {
                    return false;
                }
                if let Some(c) = line.get("color")
                    && !c.as_str().is_some_and(is_hex_3_or_6)
                {
                    return false;
                }
            }
        }
    }
    true
}

fn check_sheet_style_ref(val: &Value, names: &HashSet<String>) -> bool {
    if let Some(name) = val.as_str() {
        names.contains(name)
    } else {
        check_sheet_style(val)
    }
}

fn check_sheet_range(val: &Value) -> Option<(usize, usize, usize, usize)> {
    let s = val.as_str()?;
    let (r1, c1, r2, c2) = parse_a1_range(s)?;
    if r2 >= SHEET_MAX_ROWS || c2 >= SHEET_MAX_COLS {
        return None;
    }
    Some((r1, c1, r2, c2))
}

fn check_sheet_cell(val: &Value, names: &HashSet<String>) -> bool {
    match val {
        Value::Null | Value::Bool(_) => true,
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::String(s) => {
            let max = if s.starts_with('=') {
                SHEET_MAX_FORMULA
            } else {
                SHEET_MAX_TEXT
            };
            utf16_len(s) <= max
        }
        Value::Array(_) => false,
        Value::Object(obj) => {
            if !check_fields(obj, &["v", "f", "s", "text", "error"]) {
                return false;
            }
            if let Some(v) = obj.get("v") {
                if v.is_object() || v.is_array() || !check_sheet_cell(v, names) {
                    return false;
                }
            }
            if let Some(f) = obj.get("f") {
                let Some(fs) = f.as_str() else {
                    return false;
                };
                if fs.strip_prefix('=').unwrap_or(fs).trim().is_empty()
                    || utf16_len(fs) > SHEET_MAX_FORMULA
                {
                    return false;
                }
            }
            if let Some(s) = obj.get("s")
                && !check_sheet_style_ref(s, names)
            {
                return false;
            }
            if let Some(t) = obj.get("text")
                && !t.as_str().is_some_and(|s| utf16_len(s) <= SHEET_MAX_TEXT)
            {
                return false;
            }
            if let Some(e) = obj.get("error")
                && e.as_bool() != Some(true)
            {
                return false;
            }
            true
        }
    }
}

fn check_sheet_filter(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if !check_fields(obj, &["range", "columns"]) {
        return false;
    }
    let Some((_, c1, _, c2)) = obj.get("range").and_then(check_sheet_range) else {
        return false;
    };
    let Some(cols_val) = obj.get("columns") else {
        return true;
    };
    let Some(cols) = cols_val.as_object() else {
        return false;
    };
    for (letters, col_val) in cols {
        let Some(col) = col_letters_to_index(letters) else {
            return false;
        };
        if col < c1 || col > c2 {
            return false;
        }
        let Some(col_obj) = col_val.as_object() else {
            return false;
        };
        if let Some(values_val) = col_obj.get("values") {
            if !check_fields(col_obj, &["values", "blank"]) {
                return false;
            }
            let Some(arr) = values_val.as_array() else {
                return false;
            };
            if arr.len() > SHEET_MAX_FILTER_VALUES
                || !arr.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| utf16_len(s) <= SHEET_MAX_FILTER_VALUE)
                })
            {
                return false;
            }
            if let Some(b) = col_obj.get("blank")
                && !b.is_boolean()
            {
                return false;
            }
        } else if let Some(rules_val) = col_obj.get("rules") {
            if !check_fields(col_obj, &["rules", "and"]) {
                return false;
            }
            let Some(arr) = rules_val.as_array() else {
                return false;
            };
            if arr.is_empty() || arr.len() > 2 {
                return false;
            }
            for r in arr {
                let Some(ro) = r.as_object() else {
                    return false;
                };
                if !check_fields(ro, &["op", "value"]) {
                    return false;
                }
                if !ro
                    .get("op")
                    .and_then(Value::as_str)
                    .is_some_and(|op| FILTER_OPERATORS.contains(&op))
                {
                    return false;
                }
                let Some(rv) = ro.get("value") else {
                    return false;
                };
                let ok_num = rv.as_f64().is_some_and(f64::is_finite);
                let ok_str = rv
                    .as_str()
                    .is_some_and(|s| utf16_len(s) <= SHEET_MAX_FILTER_VALUE);
                if !ok_num && !ok_str {
                    return false;
                }
            }
            if let Some(a) = col_obj.get("and")
                && !a.is_boolean()
            {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

fn check_sheet_chart(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if !check_fields(
        obj,
        &[
            "type",
            "data",
            "by",
            "title",
            "at",
            "width",
            "height",
            "legend",
            "hiddenCells",
        ],
    ) {
        return false;
    }
    if !obj
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| CHART_TYPES.contains(&t))
    {
        return false;
    }
    let Some((r1, c1, r2, c2)) = obj.get("data").and_then(check_sheet_range) else {
        return false;
    };
    if r1 == r2 || c1 == c2 {
        return false;
    }
    if let Some(by) = obj.get("by")
        && !matches!(by.as_str(), Some("columns" | "rows"))
    {
        return false;
    }
    if let Some(t) = obj.get("title")
        && !t
            .as_str()
            .is_some_and(|s| utf16_len(s) <= SHEET_MAX_CHART_TITLE)
    {
        return false;
    }
    let Some(at_str) = obj.get("at").and_then(Value::as_str) else {
        return false;
    };
    if at_str != at_str.to_ascii_uppercase() || at_str.contains('$') {
        return false;
    }
    let Some((ar, ac)) = parse_a1_cell(at_str) else {
        return false;
    };
    if ar >= SHEET_MAX_ROWS || ac >= SHEET_MAX_COLS {
        return false;
    }
    for key in ["width", "height"] {
        if let Some(v) = obj.get(key)
            && !v
                .as_f64()
                .is_some_and(|n| n.is_finite() && (120.0..=SHEET_MAX_CHART_SIZE).contains(&n))
        {
            return false;
        }
    }
    for key in ["legend", "hiddenCells"] {
        if let Some(v) = obj.get(key)
            && !v.is_boolean()
        {
            return false;
        }
    }
    true
}

/// Validates a `workbook.json` string matching `@shared/artifact-sheet`'s `parseWorkbook`.
pub(crate) fn parse_workbook_validate(text: &str) -> Result<Value, &'static str> {
    let val: Value = serde_json::from_str(text).map_err(|_| "invalid_request")?;
    let obj = val.as_object().ok_or("invalid_request")?;
    if !check_fields(obj, &["title", "styles", "sheets", "protection"]) {
        return Err("invalid_request");
    }
    if let Some(p) = obj.get("protection")
        && !is_protection(p, BOOK_PROTECTION_FIELDS)
    {
        return Err("invalid_request");
    }
    if let Some(t) = obj.get("title")
        && !t.as_str().is_some_and(|s| utf16_len(s) <= 200)
    {
        return Err("invalid_request");
    }

    let mut style_names = HashSet::new();
    if let Some(styles_val) = obj.get("styles") {
        let styles = styles_val.as_object().ok_or("invalid_request")?;
        if styles.len() > SHEET_MAX_STYLES {
            return Err("invalid_request");
        }
        for (name, style) in styles {
            if name.is_empty()
                || name.len() > SHEET_MAX_STYLE_NAME
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err("invalid_request");
            }
            if !check_sheet_style(style) {
                return Err("invalid_request");
            }
            style_names.insert(name.clone());
        }
    }

    let sheets = obj
        .get("sheets")
        .and_then(Value::as_array)
        .ok_or("invalid_request")?;
    if sheets.is_empty() || sheets.len() > SHEET_MAX_SHEETS {
        return Err("invalid_request");
    }

    let mut total_cells = 0usize;
    let mut seen_names = HashSet::new();
    let mut any_visible = false;

    for raw_sheet in sheets {
        let sheet = raw_sheet.as_object().ok_or("invalid_request")?;
        if !check_fields(
            sheet,
            &[
                "name",
                "cells",
                "columns",
                "rows",
                "merges",
                "freeze",
                "formats",
                "filter",
                "charts",
                "hidden",
                "hiddenRows",
                "hiddenColumns",
                "protection",
            ],
        ) {
            return Err("invalid_request");
        }
        let is_hidden = match sheet.get("hidden") {
            None => false,
            Some(Value::Bool(true)) => true,
            Some(Value::String(s)) if s == "very" => true,
            _ => return Err("invalid_request"),
        };
        if !is_hidden {
            any_visible = true;
        }
        for (key, is_rows) in [("hiddenRows", true), ("hiddenColumns", false)] {
            if let Some(lines_val) = sheet.get(key) {
                let lines = lines_val.as_array().ok_or("invalid_request")?;
                if lines.len() > SHEET_MAX_ROWS {
                    return Err("invalid_request");
                }
                for l in lines {
                    let s = l.as_str().ok_or("invalid_request")?;
                    if parse_line_span(is_rows, s).is_none() {
                        return Err("invalid_request");
                    }
                }
            }
        }
        if let Some(p) = sheet.get("protection")
            && !is_protection(p, SHEET_PROTECTION_FIELDS)
        {
            return Err("invalid_request");
        }
        let name = sheet
            .get("name")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if !is_valid_sheet_name(name) || !seen_names.insert(name.to_lowercase()) {
            return Err("invalid_request");
        }
        let cells = sheet
            .get("cells")
            .and_then(Value::as_object)
            .ok_or("invalid_request")?;
        for (addr, cell_val) in cells {
            if addr != &addr.to_ascii_uppercase() || addr.contains('$') {
                return Err("invalid_request");
            }
            let Some((r, c)) = parse_a1_cell(addr) else {
                return Err("invalid_request");
            };
            if r >= SHEET_MAX_ROWS || c >= SHEET_MAX_COLS {
                return Err("invalid_request");
            }
            total_cells += 1;
            if total_cells > SHEET_MAX_CELLS {
                return Err("invalid_request");
            }
            if !check_sheet_cell(cell_val, &style_names) {
                return Err("invalid_request");
            }
        }
        if let Some(cols_val) = sheet.get("columns") {
            let cols = cols_val.as_object().ok_or("invalid_request")?;
            for (letters, width) in cols {
                let Some(ci) = col_letters_to_index(letters) else {
                    return Err("invalid_request");
                };
                if ci >= SHEET_MAX_COLS {
                    return Err("invalid_request");
                }
                if !width
                    .as_f64()
                    .is_some_and(|w| w.is_finite() && (2.0..=SHEET_MAX_WIDTH).contains(&w))
                {
                    return Err("invalid_request");
                }
            }
        }
        if let Some(rows_val) = sheet.get("rows") {
            let rows = rows_val.as_object().ok_or("invalid_request")?;
            for (row_str, height) in rows {
                if row_str.is_empty()
                    || row_str.starts_with('0')
                    || !row_str.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err("invalid_request");
                }
                let Ok(n) = row_str.parse::<usize>() else {
                    return Err("invalid_request");
                };
                if n == 0 || n > SHEET_MAX_ROWS {
                    return Err("invalid_request");
                }
                if !height
                    .as_f64()
                    .is_some_and(|h| h.is_finite() && (4.0..=SHEET_MAX_HEIGHT).contains(&h))
                {
                    return Err("invalid_request");
                }
            }
        }
        if let Some(merges_val) = sheet.get("merges") {
            let merges = merges_val.as_array().ok_or("invalid_request")?;
            if merges.len() > SHEET_MAX_MERGES {
                return Err("invalid_request");
            }
            let mut seen_ranges: Vec<(usize, usize, usize, usize)> = Vec::new();
            for m in merges {
                let (r1, c1, r2, c2) = check_sheet_range(m).ok_or("invalid_request")?;
                if r1 == r2 && c1 == c2 {
                    return Err("invalid_request");
                }
                if seen_ranges
                    .iter()
                    .any(|&(or1, oc1, or2, oc2)| or1 <= r2 && r1 <= or2 && oc1 <= c2 && c1 <= oc2)
                {
                    return Err("invalid_request");
                }
                seen_ranges.push((r1, c1, r2, c2));
            }
        }
        if let Some(freeze_val) = sheet.get("freeze") {
            let freeze = freeze_val.as_object().ok_or("invalid_request")?;
            if !check_fields(freeze, &["rows", "columns"]) {
                return Err("invalid_request");
            }
            for (k, max) in [
                ("rows", SHEET_MAX_ROWS as i64),
                ("columns", SHEET_MAX_COLS as i64),
            ] {
                if let Some(v) = freeze.get(k) {
                    let n = safe_i64(v).ok_or("invalid_request")?;
                    if n < 0 || n >= max {
                        return Err("invalid_request");
                    }
                }
            }
        }
        if let Some(fmts_val) = sheet.get("formats") {
            let fmts = fmts_val.as_array().ok_or("invalid_request")?;
            if fmts.len() > SHEET_MAX_FORMATS {
                return Err("invalid_request");
            }
            for f in fmts {
                let fo = f.as_object().ok_or("invalid_request")?;
                if !check_fields(fo, &["range", "style"]) {
                    return Err("invalid_request");
                }
                if fo.get("range").and_then(check_sheet_range).is_none() {
                    return Err("invalid_request");
                }
                if !fo
                    .get("style")
                    .is_some_and(|s| check_sheet_style_ref(s, &style_names))
                {
                    return Err("invalid_request");
                }
            }
        }
        if let Some(flt) = sheet.get("filter")
            && !check_sheet_filter(flt)
        {
            return Err("invalid_request");
        }
        if let Some(charts_val) = sheet.get("charts") {
            let charts = charts_val.as_array().ok_or("invalid_request")?;
            if charts.len() > SHEET_MAX_CHARTS {
                return Err("invalid_request");
            }
            for ch in charts {
                if !check_sheet_chart(ch) {
                    return Err("invalid_request");
                }
            }
        }
    }

    if !any_visible {
        return Err("invalid_request");
    }
    Ok(val)
}

// ---------------------------------------------------------------------------
// Slides validation (parseDeck + checkSlides)
// ---------------------------------------------------------------------------

fn check_slide_text(val: Option<&Value>, max: usize, required: bool) -> bool {
    match val {
        None => !required,
        Some(v) => {
            let Some(s) = v.as_str() else {
                return false;
            };
            if required && s.trim().is_empty() {
                return false;
            }
            s.chars().count() <= max
        }
    }
}

fn check_slide_image(val: Option<&Value>, images: &HashSet<String>) -> bool {
    let Some(s) = val.and_then(Value::as_str) else {
        return false;
    };
    is_image_path(s) && images.contains(s)
}

fn check_slide_bullets(val: Option<&Value>, max: usize, nested: bool) -> bool {
    let Some(arr) = val.and_then(Value::as_array) else {
        return false;
    };
    if arr.is_empty() || arr.len() > max {
        return false;
    }
    for item in arr {
        if item.is_string() || !nested {
            if !check_slide_text(Some(item), SLIDE_MAX_BULLET, true) {
                return false;
            }
            continue;
        }
        let Some(obj) = item.as_object() else {
            return false;
        };
        if !check_fields(obj, &["text", "bullets"]) {
            return false;
        }
        if !check_slide_text(obj.get("text"), SLIDE_MAX_BULLET, true) {
            return false;
        }
        if !check_slide_bullets(obj.get("bullets"), SLIDE_MAX_SUB_BULLETS, false) {
            return false;
        }
    }
    true
}

fn check_slide_box(obj: &Map<String, Value>) -> bool {
    for key in ["x", "y", "w", "h"] {
        let Some(n) = obj.get(key).and_then(Value::as_f64) else {
            return false;
        };
        if !n.is_finite() {
            return false;
        }
        if key == "w" || key == "h" {
            if n <= 0.0 || n > SLIDE_MAX_BOX_PX {
                return false;
            }
        } else if n.abs() > SLIDE_MAX_BOX_PX {
            return false;
        }
    }
    true
}

fn check_slide_style(obj: &Map<String, Value>) -> bool {
    if let Some(sz) = obj.get("size")
        && !sz
            .as_f64()
            .is_some_and(|n| n.is_finite() && (SLIDE_MIN_SIZE..=SLIDE_MAX_SIZE).contains(&n))
    {
        return false;
    }
    for k in ["bold", "italic", "bullets"] {
        if let Some(v) = obj.get(k)
            && !v.is_boolean()
        {
            return false;
        }
    }
    if let Some(c) = obj.get("color")
        && !c.as_str().is_some_and(is_hex_6)
    {
        return false;
    }
    if let Some(a) = obj.get("align")
        && !matches!(a.as_str(), Some("left" | "center" | "right"))
    {
        return false;
    }
    if let Some(v) = obj.get("valign")
        && !matches!(v.as_str(), Some("top" | "middle" | "bottom"))
    {
        return false;
    }
    true
}

fn diagram_ref_key(id: &str, page: Option<&str>) -> String {
    match page {
        Some(p) => format!("{id}:{p}"),
        None => id.to_owned(),
    }
}

/// Validates a `slides.json` string matching `@shared/artifact-slides`'s `parseDeck` + `checkSlides`.
pub(crate) fn parse_deck_validate(
    text: &str,
    existing_images: &HashSet<String>,
) -> Result<(), &'static str> {
    let val: Value = serde_json::from_str(text).map_err(|_| "invalid_request")?;
    let obj = val.as_object().ok_or("invalid_request")?;
    if !check_fields(obj, &["title", "theme", "aspect", "slides"]) {
        return Err("invalid_request");
    }
    if !check_slide_text(obj.get("title"), SLIDE_MAX_TITLE, false) {
        return Err("invalid_request");
    }
    if let Some(t) = obj.get("theme")
        && !matches!(t.as_str(), Some("light" | "dark"))
    {
        return Err("invalid_request");
    }
    if let Some(a) = obj.get("aspect")
        && !matches!(a.as_str(), Some("16:9" | "4:3"))
    {
        return Err("invalid_request");
    }
    let slides = obj
        .get("slides")
        .and_then(Value::as_array)
        .ok_or("invalid_request")?;
    if slides.is_empty() || slides.len() > SLIDE_MAX_SLIDES {
        return Err("invalid_request");
    }

    let mut diagram_refs = HashSet::new();

    for raw_slide in slides {
        let slide = raw_slide.as_object().ok_or("invalid_request")?;
        let layout = slide
            .get("layout")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        let (allowed_fields, parts): (&[&str], &[&str]) = match layout {
            "title" => (
                &["layout", "notes", "boxes", "elements", "title", "subtitle"],
                &["title", "subtitle"],
            ),
            "section" => (
                &["layout", "notes", "boxes", "elements", "title", "subtitle"],
                &["title", "subtitle"],
            ),
            "bullets" => (
                &[
                    "layout", "notes", "boxes", "elements", "title", "bullets", "image", "diagram",
                    "page", "alt",
                ],
                &["title", "bullets", "image", "diagram"],
            ),
            "two-column" => (
                &[
                    "layout", "notes", "boxes", "elements", "title", "left", "right",
                ],
                &["title", "left", "right"],
            ),
            "image" => (
                &[
                    "layout", "notes", "boxes", "elements", "title", "image", "alt", "caption",
                ],
                &["title", "image", "caption"],
            ),
            "diagram" => (
                &[
                    "layout", "notes", "boxes", "elements", "title", "diagram", "page", "alt",
                    "caption",
                ],
                &["title", "diagram", "caption"],
            ),
            "quote" => (
                &[
                    "layout",
                    "notes",
                    "boxes",
                    "elements",
                    "quote",
                    "attribution",
                ],
                &["quote", "attribution"],
            ),
            "stats" => (
                &["layout", "notes", "boxes", "elements", "title", "stats"],
                &["title", "stats"],
            ),
            "table" => (
                &[
                    "layout", "notes", "boxes", "elements", "title", "columns", "rows",
                ],
                &["title", "table"],
            ),
            "blank" => (&["layout", "notes", "boxes", "elements"], &[]),
            _ => return Err("invalid_request"),
        };
        if !check_fields(slide, allowed_fields) {
            return Err("invalid_request");
        }
        if !check_slide_text(slide.get("notes"), SLIDE_MAX_NOTES, false) {
            return Err("invalid_request");
        }
        if let Some(boxes_val) = slide.get("boxes") {
            let boxes = boxes_val.as_object().ok_or("invalid_request")?;
            if parts.is_empty() || !check_fields(boxes, parts) {
                return Err("invalid_request");
            }
            for (_, bval) in boxes {
                let bobj = bval.as_object().ok_or("invalid_request")?;
                if !check_fields(bobj, &["x", "y", "w", "h"]) || !check_slide_box(bobj) {
                    return Err("invalid_request");
                }
            }
        }
        if let Some(els_val) = slide.get("elements") {
            let els = els_val.as_array().ok_or("invalid_request")?;
            if els.len() > SLIDE_MAX_ELEMENTS {
                return Err("invalid_request");
            }
            for el_val in els {
                let el = el_val.as_object().ok_or("invalid_request")?;
                let etype = el
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                let efields: &[&str] = match etype {
                    "text" => &[
                        "x", "y", "w", "h", "type", "text", "role", "size", "bold", "italic",
                        "color", "align", "valign", "bullets",
                    ],
                    "image" => &["x", "y", "w", "h", "type", "image", "alt"],
                    "diagram" => &["x", "y", "w", "h", "type", "diagram", "page", "alt"],
                    "shape" => &[
                        "x", "y", "w", "h", "type", "shape", "fill", "line", "text", "size",
                        "bold", "italic", "color", "align", "valign", "bullets",
                    ],
                    "table" => &["x", "y", "w", "h", "type", "rows", "size"],
                    _ => return Err("invalid_request"),
                };
                if !check_fields(el, efields) || !check_slide_box(el) {
                    return Err("invalid_request");
                }
                match etype {
                    "text" => {
                        if !el.contains_key("text")
                            || !check_slide_text(el.get("text"), SLIDE_MAX_ELEMENT_TEXT, false)
                        {
                            return Err("invalid_request");
                        }
                        if let Some(r) = el.get("role")
                            && r.as_str() != Some("title")
                        {
                            return Err("invalid_request");
                        }
                        if !check_slide_style(el) {
                            return Err("invalid_request");
                        }
                    }
                    "image" => {
                        if !check_slide_image(el.get("image"), existing_images)
                            || !check_slide_text(el.get("alt"), SLIDE_MAX_TEXT, false)
                        {
                            return Err("invalid_request");
                        }
                    }
                    "diagram" => {
                        let did = el
                            .get("diagram")
                            .and_then(Value::as_str)
                            .filter(|s| is_artifact_id(s))
                            .ok_or("invalid_request")?;
                        let page = match el.get("page") {
                            None => None,
                            Some(v) => Some(
                                v.as_str()
                                    .filter(|s| is_diagram_id(s))
                                    .ok_or("invalid_request")?,
                            ),
                        };
                        if !check_slide_text(el.get("alt"), SLIDE_MAX_TEXT, false) {
                            return Err("invalid_request");
                        }
                        diagram_refs.insert(diagram_ref_key(did, page));
                    }
                    "shape" => {
                        if !matches!(
                            el.get("shape").and_then(Value::as_str),
                            Some("rect" | "round-rect" | "ellipse" | "line")
                        ) {
                            return Err("invalid_request");
                        }
                        for ck in ["fill", "line"] {
                            if let Some(c) = el.get(ck)
                                && !c.as_str().is_some_and(is_hex_6)
                            {
                                return Err("invalid_request");
                            }
                        }
                        if !check_slide_text(el.get("text"), SLIDE_MAX_ELEMENT_TEXT, false)
                            || !check_slide_style(el)
                        {
                            return Err("invalid_request");
                        }
                    }
                    "table" => {
                        let rows = el
                            .get("rows")
                            .and_then(Value::as_array)
                            .ok_or("invalid_request")?;
                        if rows.is_empty() || rows.len() > SLIDE_MAX_TABLE_ROWS {
                            return Err("invalid_request");
                        }
                        let width = rows[0].as_array().map(Vec::len).unwrap_or(0);
                        if width == 0 || width > SLIDE_MAX_TABLE_COLS {
                            return Err("invalid_request");
                        }
                        for r in rows {
                            let cells = r.as_array().ok_or("invalid_request")?;
                            if cells.len() != width {
                                return Err("invalid_request");
                            }
                            for c in cells {
                                if !check_slide_text(Some(c), SLIDE_MAX_CELL, false) {
                                    return Err("invalid_request");
                                }
                            }
                        }
                        if let Some(sz) = el.get("size")
                            && !sz.as_f64().is_some_and(|n| {
                                n.is_finite() && (SLIDE_MIN_SIZE..=SLIDE_MAX_SIZE).contains(&n)
                            })
                        {
                            return Err("invalid_request");
                        }
                    }
                    _ => return Err("invalid_request"),
                }
            }
        }

        match layout {
            "title" | "section" => {
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, true)
                    || !check_slide_text(slide.get("subtitle"), SLIDE_MAX_TEXT, false)
                {
                    return Err("invalid_request");
                }
            }
            "bullets" => {
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, true)
                    || !check_slide_bullets(slide.get("bullets"), SLIDE_MAX_BULLETS, true)
                {
                    return Err("invalid_request");
                }
                if slide.contains_key("image") && slide.contains_key("diagram") {
                    return Err("invalid_request");
                }
                if slide.contains_key("image")
                    && !check_slide_image(slide.get("image"), existing_images)
                {
                    return Err("invalid_request");
                }
                if let Some(dval) = slide.get("diagram") {
                    let did = dval
                        .as_str()
                        .filter(|s| is_artifact_id(s))
                        .ok_or("invalid_request")?;
                    let page = match slide.get("page") {
                        None => None,
                        Some(v) => Some(
                            v.as_str()
                                .filter(|s| is_diagram_id(s))
                                .ok_or("invalid_request")?,
                        ),
                    };
                    diagram_refs.insert(diagram_ref_key(did, page));
                } else if slide.contains_key("page") {
                    return Err("invalid_request");
                }
                if slide.contains_key("alt")
                    && !slide.contains_key("image")
                    && !slide.contains_key("diagram")
                {
                    return Err("invalid_request");
                }
                if !check_slide_text(slide.get("alt"), SLIDE_MAX_TEXT, false) {
                    return Err("invalid_request");
                }
            }
            "two-column" => {
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, false) {
                    return Err("invalid_request");
                }
                for side in ["left", "right"] {
                    let col = slide
                        .get(side)
                        .and_then(Value::as_object)
                        .ok_or("invalid_request")?;
                    if !check_fields(col, &["heading", "text", "bullets"])
                        || !check_slide_text(col.get("heading"), SLIDE_MAX_TITLE, false)
                        || !check_slide_text(col.get("text"), SLIDE_MAX_TEXT, false)
                    {
                        return Err("invalid_request");
                    }
                    if col.contains_key("bullets")
                        && !check_slide_bullets(col.get("bullets"), SLIDE_MAX_BULLETS, true)
                    {
                        return Err("invalid_request");
                    }
                    if !col.contains_key("text") && !col.contains_key("bullets") {
                        return Err("invalid_request");
                    }
                }
            }
            "image" => {
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, false)
                    || !check_slide_image(slide.get("image"), existing_images)
                    || !check_slide_text(slide.get("alt"), SLIDE_MAX_TEXT, true)
                    || !check_slide_text(slide.get("caption"), SLIDE_MAX_TEXT, false)
                {
                    return Err("invalid_request");
                }
            }
            "diagram" => {
                let did = slide
                    .get("diagram")
                    .and_then(Value::as_str)
                    .filter(|s| is_artifact_id(s))
                    .ok_or("invalid_request")?;
                let page = match slide.get("page") {
                    None => None,
                    Some(v) => Some(
                        v.as_str()
                            .filter(|s| is_diagram_id(s))
                            .ok_or("invalid_request")?,
                    ),
                };
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, false)
                    || !check_slide_text(slide.get("alt"), SLIDE_MAX_TEXT, false)
                    || !check_slide_text(slide.get("caption"), SLIDE_MAX_TEXT, false)
                {
                    return Err("invalid_request");
                }
                diagram_refs.insert(diagram_ref_key(did, page));
            }
            "quote" => {
                if !check_slide_text(slide.get("quote"), SLIDE_MAX_TEXT, true)
                    || !check_slide_text(slide.get("attribution"), SLIDE_MAX_TITLE, false)
                {
                    return Err("invalid_request");
                }
            }
            "stats" => {
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, false) {
                    return Err("invalid_request");
                }
                let stats = slide
                    .get("stats")
                    .and_then(Value::as_array)
                    .ok_or("invalid_request")?;
                if stats.is_empty() || stats.len() > SLIDE_MAX_STATS {
                    return Err("invalid_request");
                }
                for st in stats {
                    let so = st.as_object().ok_or("invalid_request")?;
                    if !check_fields(so, &["value", "label"])
                        || !check_slide_text(so.get("value"), SLIDE_MAX_CELL, true)
                        || !check_slide_text(so.get("label"), SLIDE_MAX_CELL, false)
                    {
                        return Err("invalid_request");
                    }
                }
            }
            "table" => {
                if !check_slide_text(slide.get("title"), SLIDE_MAX_TITLE, false) {
                    return Err("invalid_request");
                }
                let cols = slide
                    .get("columns")
                    .and_then(Value::as_array)
                    .ok_or("invalid_request")?;
                if cols.is_empty() || cols.len() > SLIDE_MAX_COLS {
                    return Err("invalid_request");
                }
                for c in cols {
                    if !check_slide_text(Some(c), SLIDE_MAX_CELL, false) {
                        return Err("invalid_request");
                    }
                }
                let rows = slide
                    .get("rows")
                    .and_then(Value::as_array)
                    .ok_or("invalid_request")?;
                if rows.len() > SLIDE_MAX_ROWS {
                    return Err("invalid_request");
                }
                for r in rows {
                    let cells = r.as_array().ok_or("invalid_request")?;
                    if cells.len() != cols.len() {
                        return Err("invalid_request");
                    }
                    for c in cells {
                        if !check_slide_text(Some(c), SLIDE_MAX_CELL, false) {
                            return Err("invalid_request");
                        }
                    }
                }
            }
            "blank" => {}
            _ => return Err("invalid_request"),
        }
    }

    if diagram_refs.len() > MAX_EMBEDDED_DIAGRAMS {
        return Err("invalid_request");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Diagram validation + Mermaid export (parseDiagram + writeMermaid)
// ---------------------------------------------------------------------------

fn is_forbidden_diagram_char(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x0000..=0x0008
            | 0x000b..=0x001f
            | 0x007f
            | 0x202a..=0x202e
            | 0x2066..=0x2069
            | 0xfffe
            | 0xffff
    )
}

fn check_diagram_text(val: Option<&Value>, max: usize, required: bool) -> bool {
    match val {
        None => !required,
        Some(v) => {
            let Some(s) = v.as_str() else {
                return false;
            };
            if required && s.trim().is_empty() {
                return false;
            }
            if s.chars().count() > max {
                return false;
            }
            !s.chars()
                .any(|c| c == '\r' || c == '\t' || is_forbidden_diagram_char(c))
        }
    }
}

fn check_diagram_num(val: Option<&Value>, min: f64, max: f64) -> bool {
    match val {
        None => true,
        Some(v) => v
            .as_f64()
            .is_some_and(|n| n.is_finite() && n >= min && n <= max),
    }
}

/// Validates a `diagram.json` string matching `@shared/diagram/format`'s `parseDiagram`.
pub(crate) fn parse_diagram_validate(text: &str) -> Result<Value, &'static str> {
    if utf16_len(text) > DIAGRAM_MAX_FILE_U16 {
        return Err("invalid_entry");
    }
    let val: Value = serde_json::from_str(text).map_err(|_| "invalid_entry")?;
    let obj = val.as_object().ok_or("invalid_entry")?;
    if !check_fields(obj, &["title", "pages"]) {
        return Err("invalid_entry");
    }
    if !check_diagram_text(obj.get("title"), DIAGRAM_MAX_TITLE, false) {
        return Err("invalid_entry");
    }
    let pages = obj
        .get("pages")
        .and_then(Value::as_array)
        .ok_or("invalid_entry")?;
    if pages.is_empty() || pages.len() > DIAGRAM_MAX_PAGES {
        return Err("invalid_entry");
    }

    let mut page_ids = HashSet::new();
    let mut total_nodes = 0usize;
    let mut total_edges = 0usize;

    for raw_page in pages {
        let page = raw_page.as_object().ok_or("invalid_entry")?;
        if !check_fields(page, &["id", "name", "direction", "nodes", "edges"]) {
            return Err("invalid_entry");
        }
        let pid = page
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_diagram_id(s))
            .ok_or("invalid_entry")?;
        if !page_ids.insert(pid.to_owned()) {
            return Err("invalid_entry");
        }
        if !check_diagram_text(page.get("name"), DIAGRAM_MAX_NAME, true) {
            return Err("invalid_entry");
        }
        if let Some(d) = page.get("direction")
            && !matches!(d.as_str(), Some("right" | "down" | "left" | "up"))
        {
            return Err("invalid_entry");
        }
        let nodes = page
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or("invalid_entry")?;
        if nodes.len() > DIAGRAM_MAX_NODES_PAGE {
            return Err("invalid_entry");
        }
        total_nodes += nodes.len();
        if total_nodes > DIAGRAM_MAX_ALL_NODES {
            return Err("invalid_entry");
        }
        let mut known_shapes: HashMap<&str, &str> = HashMap::new();
        for raw_node in nodes {
            let node = raw_node.as_object().ok_or("invalid_entry")?;
            if !check_fields(
                node,
                &["id", "shape", "text", "color", "lane", "x", "y", "w", "h"],
            ) {
                return Err("invalid_entry");
            }
            let nid = node
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_diagram_id(s))
                .ok_or("invalid_entry")?;
            let shape = node
                .get("shape")
                .and_then(Value::as_str)
                .filter(|s| {
                    matches!(
                        *s,
                        "step" | "decision" | "start-end" | "data" | "text" | "note" | "lane"
                    )
                })
                .ok_or("invalid_entry")?;
            if known_shapes.insert(nid, shape).is_some() {
                return Err("invalid_entry");
            }
            let max_text = if shape == "note" {
                DIAGRAM_MAX_NOTE
            } else {
                DIAGRAM_MAX_TEXT
            };
            if !check_diagram_text(node.get("text"), max_text, true) {
                return Err("invalid_entry");
            }
            if let Some(c) = node.get("color")
                && !matches!(
                    c.as_str(),
                    Some("gray" | "blue" | "green" | "amber" | "red" | "violet")
                )
            {
                return Err("invalid_entry");
            }
            if !check_diagram_num(node.get("x"), -DIAGRAM_MAX_PLACE, DIAGRAM_MAX_PLACE)
                || !check_diagram_num(node.get("y"), -DIAGRAM_MAX_PLACE, DIAGRAM_MAX_PLACE)
                || !check_diagram_num(node.get("w"), DIAGRAM_MIN_SIZE, DIAGRAM_MAX_SIZE)
                || !check_diagram_num(node.get("h"), DIAGRAM_MIN_SIZE, DIAGRAM_MAX_SIZE)
                || (node.contains_key("x") != node.contains_key("y"))
            {
                return Err("invalid_entry");
            }
        }
        for raw_node in nodes {
            let Some(node) = raw_node.as_object() else {
                continue;
            };
            if let Some(lane_val) = node.get("lane") {
                if node.get("shape").and_then(Value::as_str) == Some("lane") {
                    return Err("invalid_entry");
                }
                let lane_id = lane_val.as_str().ok_or("invalid_entry")?;
                if known_shapes.get(lane_id).copied() != Some("lane") {
                    return Err("invalid_entry");
                }
            }
        }

        if let Some(edges_val) = page.get("edges") {
            let edges = edges_val.as_array().ok_or("invalid_entry")?;
            if edges.len() > DIAGRAM_MAX_EDGES_PAGE {
                return Err("invalid_entry");
            }
            total_edges += edges.len();
            if total_edges > DIAGRAM_MAX_ALL_EDGES {
                return Err("invalid_entry");
            }
            for raw_edge in edges {
                let edge = raw_edge.as_object().ok_or("invalid_entry")?;
                if !check_fields(
                    edge,
                    &[
                        "from", "to", "text", "route", "dashed", "arrow", "color", "fromSide",
                        "toSide",
                    ],
                ) {
                    return Err("invalid_entry");
                }
                for end in ["from", "to"] {
                    let target = edge
                        .get(end)
                        .and_then(Value::as_str)
                        .ok_or("invalid_entry")?;
                    if !known_shapes.contains_key(target) {
                        return Err("invalid_entry");
                    }
                }
                if !check_diagram_text(edge.get("text"), DIAGRAM_MAX_LABEL, false) {
                    return Err("invalid_entry");
                }
                if let Some(r) = edge.get("route")
                    && !matches!(r.as_str(), Some("elbow" | "curve" | "line"))
                {
                    return Err("invalid_entry");
                }
                if let Some(a) = edge.get("arrow")
                    && !matches!(a.as_str(), Some("end" | "both" | "none"))
                {
                    return Err("invalid_entry");
                }
                if let Some(c) = edge.get("color")
                    && !matches!(
                        c.as_str(),
                        Some("gray" | "blue" | "green" | "amber" | "red" | "violet")
                    )
                {
                    return Err("invalid_entry");
                }
                for sk in ["fromSide", "toSide"] {
                    if let Some(s) = edge.get(sk)
                        && !matches!(s.as_str(), Some("top" | "right" | "bottom" | "left"))
                    {
                        return Err("invalid_entry");
                    }
                }
                if let Some(d) = edge.get("dashed")
                    && !d.is_boolean()
                {
                    return Err("invalid_entry");
                }
            }
        }
    }
    Ok(val)
}

fn is_mermaid_reserved(id: &str) -> bool {
    matches!(
        id.to_ascii_lowercase().as_str(),
        "end"
            | "subgraph"
            | "graph"
            | "flowchart"
            | "direction"
            | "style"
            | "linkstyle"
            | "class"
            | "classdef"
            | "click"
            | "href"
            | "default"
            | "call"
            | "interpolate"
            | "acctitle"
            | "accdescr"
    )
}

fn mermaid_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '#' => out.push_str("#35;"),
            '&' => out.push_str("#amp;"),
            '"' => out.push_str("#quot;"),
            '<' => out.push_str("#lt;"),
            '>' => out.push_str("#gt;"),
            '`' => out.push_str("#96;"),
            '\\' => out.push_str("#92;"),
            '\n' => out.push_str("<br/>"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn mermaid_light_paint(color: &str) -> Option<(&'static str, &'static str)> {
    match color {
        "gray" => Some(("#f1f2f4", "#a4a8b0")),
        "blue" => Some(("#e8effb", "#7fa5e6")),
        "green" => Some(("#e6f2eb", "#74b494")),
        "amber" => Some(("#faf1dd", "#d3a94c")),
        "red" => Some(("#f9e9e6", "#d98c80")),
        "violet" => Some(("#f0ebfa", "#a78fdd")),
        _ => None,
    }
}

/// Renders one validated diagram page as Mermaid flowchart text matching `writeMermaid`.
pub(crate) fn write_mermaid_page(
    diagram: &Value,
    page_index: usize,
) -> Result<String, &'static str> {
    let pages = diagram
        .get("pages")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let page = pages
        .get(page_index)
        .or_else(|| pages.first())
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let name = page
        .get("name")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    let direction = match page.get("direction").and_then(Value::as_str) {
        Some("left") => "RL",
        Some("down") => "TB",
        Some("up") => "BT",
        _ => "LR",
    };
    let nodes = page
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let empty_edges = Vec::new();
    let edges = page
        .get("edges")
        .and_then(Value::as_array)
        .unwrap_or(&empty_edges);

    let mut taken: HashSet<String> = nodes
        .iter()
        .filter_map(|n| n.get("id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    let mut ids: HashMap<String, String> = HashMap::new();
    for n in nodes {
        let Some(nid) = n.get("id").and_then(Value::as_str) else {
            continue;
        };
        let needs_rename = is_mermaid_reserved(nid)
            || nid.starts_with('-')
            || nid.ends_with('-')
            || nid.contains("--");
        if !needs_rename {
            ids.insert(nid.to_owned(), nid.to_owned());
        } else {
            let mut collapsed = String::new();
            let mut prev_dash = false;
            for ch in nid.chars() {
                if ch == '-' {
                    if !prev_dash {
                        collapsed.push('_');
                        prev_dash = true;
                    }
                } else {
                    prev_dash = false;
                    collapsed.push(ch);
                }
            }
            let base = format!("n_{collapsed}");
            let mut cand = base.clone();
            let mut n_idx = 2usize;
            while taken.contains(&cand) {
                cand = format!("{base}_{n_idx}");
                n_idx += 1;
            }
            taken.insert(cand.clone());
            ids.insert(nid.to_owned(), cand);
        }
    }

    let title_json = serde_json::to_string(name).map_err(|_| "request_failed")?;
    let mut lines = vec![
        "---".to_owned(),
        format!("title: {title_json}"),
        "---".to_owned(),
        format!("flowchart {direction}"),
    ];

    let push_node = |lines: &mut Vec<String>, item: &Map<String, Value>, indent: &str| {
        let Some(nid) = item.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(mapped) = ids.get(nid) else {
            return;
        };
        let shape = item.get("shape").and_then(Value::as_str).unwrap_or("step");
        let text = item.get("text").and_then(Value::as_str).unwrap_or("");
        let (open, close) = match shape {
            "decision" => ("{", "}"),
            "start-end" => ("([", "])"),
            "data" => ("[(", ")]"),
            "note" => (">", "]"),
            _ => ("[", "]"),
        };
        lines.push(format!(
            "{indent}{mapped}{open}{}{close}",
            mermaid_quote(text)
        ));
    };

    for raw_lane in nodes {
        let Some(lane) = raw_lane.as_object() else {
            continue;
        };
        if lane.get("shape").and_then(Value::as_str) != Some("lane") {
            continue;
        }
        let Some(lid) = lane.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(mapped) = ids.get(lid) else {
            continue;
        };
        let ltext = lane.get("text").and_then(Value::as_str).unwrap_or("");
        lines.push(format!("  subgraph {mapped}[{}]", mermaid_quote(ltext)));
        for raw_item in nodes {
            if let Some(item) = raw_item.as_object()
                && item.get("lane").and_then(Value::as_str) == Some(lid)
            {
                push_node(&mut lines, item, "    ");
            }
        }
        lines.push("  end".to_owned());
    }

    for raw_item in nodes {
        if let Some(item) = raw_item.as_object()
            && item.get("shape").and_then(Value::as_str) != Some("lane")
            && item.get("lane").is_none()
        {
            push_node(&mut lines, item, "  ");
        }
    }

    for raw_edge in edges {
        let Some(edge) = raw_edge.as_object() else {
            continue;
        };
        let Some(from_id) = edge
            .get("from")
            .and_then(Value::as_str)
            .and_then(|s| ids.get(s))
        else {
            continue;
        };
        let Some(to_id) = edge
            .get("to")
            .and_then(Value::as_str)
            .and_then(|s| ids.get(s))
        else {
            continue;
        };
        let arrow = edge.get("arrow").and_then(Value::as_str).unwrap_or("end");
        let dashed = edge.get("dashed").and_then(Value::as_bool) == Some(true);
        let line = match (dashed, arrow) {
            (true, "both") => "<-.->",
            (true, "none") => "-.-",
            (true, _) => "-.->",
            (false, "both") => "<-->",
            (false, "none") => "---",
            (false, _) => "-->",
        };
        let words = match edge.get("text").and_then(Value::as_str) {
            Some(t) if !t.is_empty() => format!("|{}|", mermaid_quote(t)),
            _ => String::new(),
        };
        lines.push(format!("  {from_id} {line}{words} {to_id}"));
    }

    let mut class_order: Vec<String> = Vec::new();
    let mut classed: HashMap<String, Vec<String>> = HashMap::new();
    for raw_item in nodes {
        let Some(item) = raw_item.as_object() else {
            continue;
        };
        let Some(mapped) = item
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| ids.get(s))
        else {
            continue;
        };
        let mut names = Vec::new();
        if let Some(c) = item.get("color").and_then(Value::as_str) {
            names.push(c);
        }
        if item.get("shape").and_then(Value::as_str) == Some("text") {
            names.push("text");
        }
        for name in names {
            if !classed.contains_key(name) {
                class_order.push(name.to_owned());
            }
            classed
                .entry(name.to_owned())
                .or_default()
                .push(mapped.clone());
        }
    }

    for name in class_order {
        if let Some(members) = classed.get(&name) {
            if name == "text" {
                lines.push("  classDef text fill:none,stroke:none".to_owned());
            } else if let Some((fill, stroke)) = mermaid_light_paint(&name) {
                lines.push(format!(
                    "  classDef {name} fill:{fill},stroke:{stroke},color:#383838"
                ));
            } else {
                continue;
            }
            lines.push(format!("  class {} {name}", members.join(",")));
        }
    }

    Ok(format!("{}\n", lines.join("\n")))
}

// ---------------------------------------------------------------------------
// Canvas document validation (parseCanvasDoc + missingPageFiles)
// ---------------------------------------------------------------------------

fn check_canvas_coord(val: Option<&Value>) -> bool {
    val.and_then(Value::as_f64)
        .is_some_and(|n| n.is_finite() && n.abs() <= CANVAS_COORD_MAX)
}

fn check_canvas_page_file(val: Option<&Value>) -> Option<String> {
    let raw = val.and_then(Value::as_str)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 512 {
        return None;
    }
    if trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        || trimmed.starts_with(ARTIFACT_RESERVED)
        || !is_html_path(trimmed)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Validates `canvas.json` matching `@shared/canvas-doc`'s `parseCanvasDoc` + `missingPageFiles`.
/// Returns the page count on success.
pub(crate) fn parse_canvas_doc_validate(
    json_text: &str,
    available_files: &HashSet<String>,
) -> Result<usize, &'static str> {
    if utf16_len(json_text) > CANVAS_MAX_CHARS {
        return Err("bad_canvas");
    }
    let val: Value = serde_json::from_str(json_text).map_err(|_| "bad_canvas")?;
    let obj = val.as_object().ok_or("bad_canvas")?;
    if !check_fields(obj, &["format", "canvases", "pages", "notes"]) {
        return Err("bad_canvas");
    }
    if let Some(fmt) = obj.get("format")
        && safe_i64(fmt) != Some(1)
    {
        return Err("bad_canvas");
    }

    let mut kinds: HashMap<String, &'static str> = HashMap::new();
    let mut canvas_ids: Vec<String> = Vec::new();
    if let Some(raw_canvases) = obj.get("canvases") {
        let arr = raw_canvases.as_array().ok_or("bad_canvas")?;
        if arr.len() > CANVAS_MAX_CANVASES {
            return Err("bad_canvas");
        }
        for c_val in arr {
            let c = c_val.as_object().ok_or("bad_canvas")?;
            if !check_fields(c, &["id", "name"]) {
                return Err("bad_canvas");
            }
            let cid = c
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_canvas_page_id(s))
                .ok_or("bad_canvas")?;
            let cname = c
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= CANVAS_NAME_CHARS)
                .ok_or("bad_canvas")?;
            let _ = cname;
            if kinds.insert(cid.to_owned(), "canvas").is_some() {
                return Err("bad_canvas");
            }
            canvas_ids.push(cid.to_owned());
        }
    }
    if canvas_ids.is_empty() {
        kinds.insert("canvas-1".to_owned(), "canvas");
        canvas_ids.push("canvas-1".to_owned());
    }
    let only_one_canvas = if canvas_ids.len() == 1 {
        Some(canvas_ids[0].as_str())
    } else {
        None
    };

    let mut page_refs: Vec<(String, String)> = Vec::new();
    if let Some(raw_pages) = obj.get("pages") {
        let arr = raw_pages.as_array().ok_or("bad_canvas")?;
        if arr.len() > CANVAS_MAX_PAGES {
            return Err("bad_canvas");
        }
        for p_val in arr {
            let p = p_val.as_object().ok_or("bad_canvas")?;
            if !check_fields(
                p,
                &[
                    "id", "canvas", "name", "file", "x", "y", "width", "height", "locked",
                ],
            ) {
                return Err("bad_canvas");
            }
            let pid = p
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_canvas_page_id(s))
                .ok_or("bad_canvas")?;
            let canvas_ref = match p.get("canvas") {
                None => only_one_canvas.ok_or("bad_canvas")?,
                Some(v) => v
                    .as_str()
                    .filter(|s| is_canvas_page_id(s))
                    .ok_or("bad_canvas")?,
            };
            let _name = p
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= CANVAS_NAME_CHARS)
                .ok_or("bad_canvas")?;
            let file = check_canvas_page_file(p.get("file")).ok_or("bad_canvas")?;
            if !available_files.contains(&file) {
                return Err("bad_canvas");
            }
            for coord_k in ["x", "y"] {
                if let Some(v) = p.get(coord_k)
                    && !v.is_null()
                    && !check_canvas_coord(Some(v))
                {
                    return Err("bad_canvas");
                }
            }
            for dim_k in ["width", "height"] {
                if let Some(v) = p.get(dim_k)
                    && !v.as_f64().is_some_and(|n| {
                        n.is_finite() && (CANVAS_PAGE_MIN..=CANVAS_PAGE_MAX).contains(&n)
                    })
                {
                    return Err("bad_canvas");
                }
            }
            if let Some(l) = p.get("locked")
                && !l.is_boolean()
            {
                return Err("bad_canvas");
            }
            if kinds.insert(pid.to_owned(), "page").is_some() {
                return Err("bad_canvas");
            }
            page_refs.push((pid.to_owned(), canvas_ref.to_owned()));
        }
    }

    let mut note_links: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    if let Some(raw_notes) = obj.get("notes") {
        let arr = raw_notes.as_array().ok_or("bad_canvas")?;
        if arr.len() > CANVAS_MAX_NOTES {
            return Err("bad_canvas");
        }
        for n_val in arr {
            let n = n_val.as_object().ok_or("bad_canvas")?;
            let kind = n
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| NOTE_KINDS.contains(k))
                .ok_or("bad_canvas")?;
            let allowed: &[&str] = match kind {
                "text" => &[
                    "id", "canvas", "kind", "color", "locked", "by", "x", "y", "text", "size",
                ],
                "sticky" => &[
                    "id", "canvas", "kind", "color", "locked", "by", "x", "y", "width", "text",
                    "done",
                ],
                "pen" => &[
                    "id", "canvas", "kind", "color", "locked", "by", "points", "width", "marker",
                ],
                _ => &[
                    "id", "canvas", "kind", "color", "locked", "by", "x1", "y1", "x2", "y2",
                    "width", "from", "to",
                ],
            };
            if !check_fields(n, allowed) {
                return Err("bad_canvas");
            }
            let nid = n
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_canvas_page_id(s))
                .ok_or("bad_canvas")?;
            let canvas_ref = match n.get("canvas") {
                None => only_one_canvas.ok_or("bad_canvas")?,
                Some(v) => v
                    .as_str()
                    .filter(|s| is_canvas_page_id(s))
                    .ok_or("bad_canvas")?,
            };
            if let Some(c) = n.get("color")
                && !c.as_str().is_some_and(|s| NOTE_COLORS.contains(&s))
            {
                return Err("bad_canvas");
            }
            if let Some(l) = n.get("locked")
                && !l.is_boolean()
            {
                return Err("bad_canvas");
            }
            if let Some(by) = n.get("by")
                && !by.is_null()
                && !by
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && utf16_len(s) <= 200)
            {
                return Err("bad_canvas");
            }
            let mut from_ref = None;
            let mut to_ref = None;
            match kind {
                "text" => {
                    if !check_canvas_coord(n.get("x")) || !check_canvas_coord(n.get("y")) {
                        return Err("bad_canvas");
                    }
                    let txt = n.get("text").and_then(Value::as_str).ok_or("bad_canvas")?;
                    if txt.trim().is_empty() || txt.chars().count() > CANVAS_NOTE_TEXT_CHARS {
                        return Err("bad_canvas");
                    }
                    if let Some(sz) = n.get("size")
                        && !check_canvas_coord(Some(sz))
                    {
                        return Err("bad_canvas");
                    }
                }
                "sticky" => {
                    if !check_canvas_coord(n.get("x")) || !check_canvas_coord(n.get("y")) {
                        return Err("bad_canvas");
                    }
                    if let Some(w) = n.get("width")
                        && !check_canvas_coord(Some(w))
                    {
                        return Err("bad_canvas");
                    }
                    let txt = n.get("text").and_then(Value::as_str).ok_or("bad_canvas")?;
                    if txt.chars().count() > CANVAS_NOTE_TEXT_CHARS {
                        return Err("bad_canvas");
                    }
                    if let Some(d) = n.get("done")
                        && !d.is_boolean()
                    {
                        return Err("bad_canvas");
                    }
                }
                "pen" => {
                    let pts = n
                        .get("points")
                        .and_then(Value::as_array)
                        .ok_or("bad_canvas")?;
                    if pts.len() < 3 || pts.len() % 3 != 0 || pts.len() > CANVAS_MAX_PEN_NUMBERS {
                        return Err("bad_canvas");
                    }
                    for (idx, pv) in pts.iter().enumerate() {
                        if idx % 3 == 2 {
                            if !pv
                                .as_f64()
                                .is_some_and(|p| p.is_finite() && (0.0..=1.0).contains(&p))
                            {
                                return Err("bad_canvas");
                            }
                        } else if !check_canvas_coord(Some(pv)) {
                            return Err("bad_canvas");
                        }
                    }
                    if let Some(w) = n.get("width")
                        && !w
                            .as_f64()
                            .is_some_and(|v| v.is_finite() && (0.5..=64.0).contains(&v))
                    {
                        return Err("bad_canvas");
                    }
                    if let Some(m) = n.get("marker")
                        && !m.is_boolean()
                    {
                        return Err("bad_canvas");
                    }
                }
                _ => {
                    for k in ["x1", "y1", "x2", "y2"] {
                        if !check_canvas_coord(n.get(k)) {
                            return Err("bad_canvas");
                        }
                    }
                    if let Some(w) = n.get("width")
                        && !w
                            .as_f64()
                            .is_some_and(|v| v.is_finite() && (0.5..=64.0).contains(&v))
                    {
                        return Err("bad_canvas");
                    }
                    if let Some(f) = n.get("from")
                        && !f.is_null()
                    {
                        let s = f
                            .as_str()
                            .filter(|s| is_canvas_page_id(s))
                            .ok_or("bad_canvas")?;
                        from_ref = Some(s.to_owned());
                    }
                    if let Some(t) = n.get("to")
                        && !t.is_null()
                    {
                        let s = t
                            .as_str()
                            .filter(|s| is_canvas_page_id(s))
                            .ok_or("bad_canvas")?;
                        to_ref = Some(s.to_owned());
                    }
                }
            }
            if kinds.insert(nid.to_owned(), "note").is_some() {
                return Err("bad_canvas");
            }
            note_links.push((canvas_ref.to_owned(), from_ref, to_ref));
        }
    }

    for (_, canvas_ref) in &page_refs {
        if kinds.get(canvas_ref).copied() != Some("canvas") {
            return Err("bad_canvas");
        }
    }
    for (canvas_ref, from_ref, to_ref) in &note_links {
        if kinds.get(canvas_ref).copied() != Some("canvas") {
            return Err("bad_canvas");
        }
        for end in [from_ref, to_ref] {
            if let Some(pid) = end
                && kinds.get(pid).copied() != Some("page")
            {
                return Err("bad_canvas");
            }
        }
    }

    Ok(page_refs.len())
}
