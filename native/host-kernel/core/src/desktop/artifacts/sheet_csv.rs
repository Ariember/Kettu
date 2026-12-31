use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::types::*;
use super::validate::{
    SHEET_MAX_CELLS, SHEET_MAX_COLS, SHEET_MAX_NAME, SHEET_MAX_ROWS, SHEET_MAX_TEXT,
    col_index_to_letters, col_letters_to_index, parse_a1_cell, parse_a1_range, parse_line_span,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct CsvCell {
    pub(crate) text: String,
    pub(crate) formula: Option<String>,
    pub(crate) is_text: bool,
}

fn is_pure_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0usize;
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
        if i >= bytes.len() {
            return false;
        }
    }
    let mut digits = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        digits += 1;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let mut frac = 0usize;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            frac += 1;
            i += 1;
        }
        if digits == 0 && frac == 0 {
            return false;
        }
    } else if digits == 0 {
        return false;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let mut exp_digits = 0usize;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            exp_digits += 1;
            i += 1;
        }
        if exp_digits == 0 {
            return false;
        }
    }
    i == bytes.len()
}

fn has_leading_plus_or_zero_digit(field: &str) -> bool {
    let trimmed = field.trim_start();
    if trimmed.starts_with('+') {
        return true;
    }
    let rest = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let b = rest.as_bytes();
    b.len() >= 2 && b[0] == b'0' && b[1].is_ascii_digit()
}

fn normal_formula(formula: &str) -> String {
    format!("={}", formula.strip_prefix('=').unwrap_or(formula))
}

fn js_number_string(n: f64) -> String {
    if n == 0.0 {
        return "0".to_owned();
    }
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE_INT as f64 {
        return (n as i64).to_string();
    }
    format!("{n}")
}

fn format_json_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64()
                && f.is_finite()
            {
                js_number_string(f)
            } else {
                String::new()
            }
        }
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn is_text_of_number(text: &str, cell_obj: &Map<String, Value>) -> bool {
    if cell_obj.contains_key("f") {
        return false;
    }
    let Some(v) = cell_obj.get("v").and_then(Value::as_f64) else {
        return false;
    };
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.parse::<f64>().is_ok_and(|parsed| parsed == v)
}

#[derive(Debug, Clone)]
struct ResolvedCell {
    row: usize,
    col: usize,
    value: Value,
    formula: Option<String>,
    text: Option<String>,
    has_format: bool,
}

fn resolve_sheet_cells(book: &Value, sheet: &Map<String, Value>) -> Vec<ResolvedCell> {
    let styles = book.get("styles").and_then(Value::as_object);
    let style_has_format = |s_val: Option<&Value>| -> bool {
        let Some(sv) = s_val else {
            return false;
        };
        if let Some(name) = sv.as_str() {
            styles
                .and_then(|m| m.get(name))
                .and_then(Value::as_object)
                .and_then(|o| o.get("format"))
                .and_then(Value::as_str)
                .is_some_and(|f| !f.is_empty())
        } else {
            sv.as_object()
                .and_then(|o| o.get("format"))
                .and_then(Value::as_str)
                .is_some_and(|f| !f.is_empty())
        }
    };

    let mut map: HashMap<(usize, usize), ResolvedCell> = HashMap::new();
    if let Some(fmts) = sheet.get("formats").and_then(Value::as_array) {
        for fmt in fmts {
            let Some(fo) = fmt.as_object() else {
                continue;
            };
            let Some(range_str) = fo.get("range").and_then(Value::as_str) else {
                continue;
            };
            let Some((r1, c1, r2, c2)) = parse_a1_range(range_str) else {
                continue;
            };
            let has_fmt = style_has_format(fo.get("style"));
            if !has_fmt {
                continue;
            }
            for r in r1..=r2 {
                for c in c1..=c2 {
                    let entry = map.entry((r, c)).or_insert_with(|| ResolvedCell {
                        row: r,
                        col: c,
                        value: Value::Null,
                        formula: None,
                        text: None,
                        has_format: false,
                    });
                    entry.has_format = true;
                }
            }
        }
    }

    if let Some(cells) = sheet.get("cells").and_then(Value::as_object) {
        for (addr, input) in cells {
            let Some((row, col)) = parse_a1_cell(addr) else {
                continue;
            };
            let entry = map.entry((row, col)).or_insert_with(|| ResolvedCell {
                row,
                col,
                value: Value::Null,
                formula: None,
                text: None,
                has_format: false,
            });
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
                Value::Object(obj) => {
                    if let Some(f) = obj.get("f").and_then(Value::as_str) {
                        entry.formula = Some(normal_formula(f));
                    }
                    if let Some(v) = obj.get("v") {
                        entry.value = v.clone();
                    }
                    if let Some(t) = obj.get("text").and_then(Value::as_str)
                        && is_text_of_number(t, obj)
                    {
                        entry.text = Some(t.to_owned());
                    }
                    if style_has_format(obj.get("s")) {
                        entry.has_format = true;
                    }
                }
                Value::Array(_) => {}
            }
        }
    }

    let mut out: Vec<ResolvedCell> = map
        .into_values()
        .filter(|c| !c.value.is_null() || c.formula.is_some())
        .collect();
    out.sort_by_key(|c| (c.row, c.col));
    out
}

fn rule_holds(op: &str, rule_val: &Value, cell_val: &Value) -> bool {
    let to_num = |v: &Value| -> Option<f64> {
        if let Some(f) = v.as_f64()
            && f.is_finite()
        {
            return Some(f);
        }
        if let Some(s) = v.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty()
                && let Ok(f) = trimmed.parse::<f64>()
                && f.is_finite()
            {
                return Some(f);
            }
        }
        None
    };

    if let Some(target) = to_num(rule_val) {
        let Some(n) = to_num(cell_val) else {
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

    let cell_text = match cell_val {
        Value::Null => String::new(),
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        Value::Number(_) => format_json_value(cell_val).to_lowercase(),
        Value::String(s) => s.to_lowercase(),
        _ => String::new(),
    };
    let wanted = match rule_val {
        Value::Null => String::new(),
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        Value::Number(_) => format_json_value(rule_val).to_lowercase(),
        Value::String(s) => s.to_lowercase(),
        _ => String::new(),
    };
    match op {
        "=" => cell_text == wanted,
        "!=" => cell_text != wanted,
        ">" => cell_text > wanted,
        ">=" => cell_text >= wanted,
        "<" => cell_text < wanted,
        "<=" => cell_text <= wanted,
        _ => false,
    }
}

fn filter_keeps_cell(col_obj: &Map<String, Value>, cell: Option<&ResolvedCell>) -> bool {
    let val = cell.map(|c| &c.value).unwrap_or(&Value::Null);
    if let Some(values) = col_obj.get("values").and_then(Value::as_array) {
        if val.is_number() && cell.is_some_and(|c| c.has_format) {
            return true;
        }
        let empty = val.is_null() || val.as_str() == Some("");
        if empty {
            return col_obj.get("blank").and_then(Value::as_bool) == Some(true);
        }
        let text = format_json_value(val);
        return values.iter().any(|v| v.as_str() == Some(text.as_str()));
    }
    if let Some(rules) = col_obj.get("rules").and_then(Value::as_array) {
        let and_mode = col_obj.get("and").and_then(Value::as_bool) == Some(true);
        let mut results = Vec::with_capacity(rules.len());
        for r in rules {
            if let Some(ro) = r.as_object()
                && let Some(op) = ro.get("op").and_then(Value::as_str)
                && let Some(rv) = ro.get("value")
            {
                results.push(rule_holds(op, rv, val));
            }
        }
        if and_mode {
            return results.iter().all(|&b| b);
        }
        return results.iter().any(|&b| b);
    }
    true
}

fn hidden_rows_and_cols(
    book: &Value,
    sheet: &Map<String, Value>,
    resolved: &[ResolvedCell],
) -> (Vec<(usize, usize)>, Vec<(usize, usize)>, HashSet<usize>) {
    let mut row_spans = Vec::new();
    if let Some(arr) = sheet.get("hiddenRows").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str()
                && let Some(span) = parse_line_span(true, s)
            {
                row_spans.push(span);
            }
        }
    }
    let mut col_spans = Vec::new();
    if let Some(arr) = sheet.get("hiddenColumns").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str()
                && let Some(span) = parse_line_span(false, s)
            {
                col_spans.push(span);
            }
        }
    }
    let mut filtered_out = HashSet::new();
    if let Some(filter) = sheet.get("filter").and_then(Value::as_object)
        && let Some(range_str) = filter.get("range").and_then(Value::as_str)
        && let Some((r1, _, r2, _)) = parse_a1_range(range_str)
        && let Some(cols_obj) = filter.get("columns").and_then(Value::as_object)
        && !cols_obj.is_empty()
    {
        let mut cell_map: HashMap<(usize, usize), &ResolvedCell> = HashMap::new();
        for c in resolved {
            cell_map.insert((c.row, c.col), c);
        }
        let col_filters: Vec<(usize, &Map<String, Value>)> = cols_obj
            .iter()
            .filter_map(|(letters, v)| Some((col_letters_to_index(letters)?, v.as_object()?)))
            .collect();
        for row in (r1 + 1)..=r2 {
            let keep = col_filters.iter().all(|&(col, col_obj)| {
                filter_keeps_cell(col_obj, cell_map.get(&(row, col)).copied())
            });
            if !keep {
                filtered_out.insert(row);
            }
        }
    }
    let _ = book;
    (row_spans, col_spans, filtered_out)
}

pub(crate) fn shown_sheet_index(sheets: &[Value], asked: usize) -> usize {
    if sheets.is_empty() {
        return 0;
    }
    let at = asked.min(sheets.len() - 1);
    let is_hidden = |s: &Value| {
        s.as_object()
            .and_then(|o| o.get("hidden"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
    };
    if !is_hidden(&sheets[at]) {
        return at;
    }
    if let Some(next) = ((at + 1)..sheets.len()).find(|&i| !is_hidden(&sheets[i])) {
        return next;
    }
    (0..sheets.len())
        .rev()
        .find(|&i| !is_hidden(&sheets[i]))
        .unwrap_or(0)
}

pub(crate) fn csv_cells(book: &Value, sheet: &Map<String, Value>) -> Vec<Vec<CsvCell>> {
    let resolved = resolve_sheet_cells(book, sheet);
    if resolved.is_empty() {
        return Vec::new();
    }
    let max_r = resolved.iter().map(|c| c.row).max().unwrap_or(0);
    let max_c = resolved.iter().map(|c| c.col).max().unwrap_or(0);
    let mut grid = vec![vec![CsvCell::default(); max_c + 1]; max_r + 1];
    for c in resolved {
        if c.row > max_r || c.col > max_c {
            continue;
        }
        let is_text = c.value.is_string();
        let text = if let Some(t) = c.text {
            t
        } else if !c.value.is_null() {
            format_json_value(&c.value)
        } else if let Some(ref f) = c.formula {
            f.clone()
        } else {
            String::new()
        };
        grid[c.row][c.col] = CsvCell {
            text,
            formula: c.formula,
            is_text,
        };
    }
    grid
}

fn csv_field(value: &str) -> String {
    let needs_quote = value.contains([',', '"', '\n', '\r']) || value != value.trim();
    if needs_quote {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn exported_csv_text(cell: &CsvCell) -> String {
    if cell.is_text
        && cell
            .text
            .bytes()
            .next()
            .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'))
        && !is_pure_number(&cell.text)
    {
        format!("'{}", cell.text)
    } else {
        cell.text.clone()
    }
}

/// Exports one sheet of a validated workbook as UTF-8 CSV with leading BOM (`\u{FEFF}`) and CRLF.
pub(crate) fn export_sheet_csv(book: &Value, asked_sheet: usize) -> Result<String, &'static str> {
    let sheets = book
        .get("sheets")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    if sheets.is_empty() {
        return Err("request_failed");
    }
    let idx = shown_sheet_index(
        sheets,
        if asked_sheet < sheets.len() {
            asked_sheet
        } else {
            0
        },
    );
    let sheet = sheets[idx].as_object().ok_or("request_failed")?;
    let resolved = resolve_sheet_cells(book, sheet);
    let (row_spans, col_spans, filtered_out) = hidden_rows_and_cols(book, sheet, &resolved);
    let grid = csv_cells(book, sheet);

    let in_spans =
        |spans: &[(usize, usize)], n: usize| spans.iter().any(|&(a, b)| n >= a && n <= b);

    let mut out = String::from("\u{feff}");
    for (r_idx, row) in grid.iter().enumerate() {
        if filtered_out.contains(&r_idx) || in_spans(&row_spans, r_idx) {
            continue;
        }
        let mut first = true;
        for (c_idx, cell) in row.iter().enumerate() {
            if in_spans(&col_spans, c_idx) {
                continue;
            }
            if !first {
                out.push(',');
            }
            first = false;
            out.push_str(&csv_field(&exported_csv_text(cell)));
        }
        out.push_str("\r\n");
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// CSV import & diff-preserving save-back (parseCsv, readCsvWorkbook, csvOver)
// ---------------------------------------------------------------------------

pub(crate) fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    let chars: Vec<char> = source.chars().collect();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if quoted {
            if ch == '"' {
                if chars.get(i + 1) == Some(&'"') {
                    field.push('"');
                    i += 2;
                    continue;
                }
                quoted = false;
            } else {
                field.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '"' && field.is_empty() {
            quoted = true;
        } else if ch == ',' {
            row.push(std::mem::take(&mut field));
        } else if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(ch);
        }
        i += 1;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn csv_cell_input(field: &str) -> Option<Value> {
    if field.is_empty() {
        return None;
    }
    let trimmed = field.trim();
    if is_pure_number(trimmed) && !has_leading_plus_or_zero_digit(field) {
        if let Ok(n) = trimmed.parse::<f64>()
            && n.is_finite()
        {
            let has_exp = field.contains(['e', 'E']);
            let exact = has_exp || n.abs() <= MAX_SAFE_INT as f64;
            let repr = js_number_string(n);
            if exact && repr.len() <= 17 {
                if repr == field {
                    return if n.fract() == 0.0 && n.abs() <= MAX_SAFE_INT as f64 {
                        Some(json!(n as i64))
                    } else {
                        Some(json!(n))
                    };
                }
                if utf16_len(field) <= SHEET_MAX_TEXT {
                    let v = if n.fract() == 0.0 && n.abs() <= MAX_SAFE_INT as f64 {
                        json!(n as i64)
                    } else {
                        json!(n)
                    };
                    return Some(json!({ "v": v, "text": field }));
                }
            }
        }
    }
    if utf16_len(field) > SHEET_MAX_TEXT {
        Some(Value::String(slice_utf16(field, SHEET_MAX_TEXT).to_owned()))
    } else {
        Some(Value::String(field.to_owned()))
    }
}

fn clip_sheet_name(text: &str, max_u16: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if units + len > max_u16 {
            break;
        }
        out.push(ch);
        units += len;
    }
    out.trim_end_matches(|c: char| c.is_whitespace() || c == '\'')
        .to_owned()
}

pub(crate) fn sheet_name_from(text: &str) -> String {
    let replaced: String = text
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let stripped = replaced.trim_start_matches(|c: char| c.is_whitespace() || c == '\'');
    let cleaned = clip_sheet_name(stripped, SHEET_MAX_NAME);
    if cleaned.is_empty() {
        return "Sheet1".to_owned();
    }
    if cleaned.eq_ignore_ascii_case("history") {
        format!("{cleaned}_")
    } else {
        cleaned
    }
}

/// Converts CSV text into a validated workbook JSON value and office loss counts.
pub(crate) fn read_csv_workbook(text: &str, name: &str) -> (Value, Vec<(String, usize)>) {
    let mut cells = Map::new();
    let mut count = 0usize;
    let mut lost_rows = 0usize;
    let mut last_lost_row: Option<usize> = None;
    let mut lost_cols: HashSet<usize> = HashSet::new();
    let mut lost_cells = 0usize;
    let mut lost_texts = 0usize;

    for (row_idx, fields) in parse_csv(text).into_iter().enumerate() {
        for (col_idx, field) in fields.into_iter().enumerate() {
            let Some(cell_val) = csv_cell_input(&field) else {
                continue;
            };
            if row_idx >= SHEET_MAX_ROWS {
                if last_lost_row != Some(row_idx) {
                    lost_rows += 1;
                    last_lost_row = Some(row_idx);
                }
                continue;
            }
            if col_idx >= SHEET_MAX_COLS {
                lost_cols.insert(col_idx);
                continue;
            }
            if count >= SHEET_MAX_CELLS {
                lost_cells += 1;
                continue;
            }
            if utf16_len(&field) > SHEET_MAX_TEXT {
                lost_texts += 1;
            }
            let addr = format!("{}{}", col_index_to_letters(col_idx), row_idx + 1);
            cells.insert(addr, cell_val);
            count += 1;
        }
    }

    let mut lost = Vec::new();
    if lost_rows > 0 {
        lost.push(("rows".to_owned(), lost_rows));
    }
    if !lost_cols.is_empty() {
        lost.push(("columns".to_owned(), lost_cols.len()));
    }
    if lost_cells > 0 {
        lost.push(("cells".to_owned(), lost_cells));
    }
    if lost_texts > 0 {
        lost.push(("texts".to_owned(), lost_texts));
    }

    let book = json!({
        "sheets": [{
            "name": sheet_name_from(name),
            "cells": Value::Object(cells),
        }]
    });
    (book, lost)
}

pub(crate) fn csv_office_summary(book: &Value) -> (usize, usize) {
    let mut max_row = 0usize;
    let mut max_col = 0usize;
    if let Some(cells) = book
        .get("sheets")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .and_then(Value::as_object)
        .and_then(|s| s.get("cells"))
        .and_then(Value::as_object)
    {
        for addr in cells.keys() {
            if let Some((r, c)) = parse_a1_cell(addr) {
                max_row = max_row.max(r + 1);
                max_col = max_col.max(c + 1);
            }
        }
    }
    (max_row, max_col)
}

pub(crate) fn csv_shape_of(bytes: &[u8]) -> (bool, bool) {
    let bom = bytes.len() >= 3 && bytes[0] == 0xef && bytes[1] == 0xbb && bytes[2] == 0xbf;
    let crlf = bytes
        .iter()
        .position(|&b| b == b'\n')
        .is_some_and(|lf| lf > 0 && bytes[lf - 1] == b'\r');
    (bom, crlf)
}

pub(crate) fn csv_as(bytes: &[u8], bom: bool, crlf: bool) -> Vec<u8> {
    let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let mut text = String::from_utf8_lossy(slice).into_owned();
    if !crlf {
        text = text.replace("\r\n", "\n");
    }
    if bom {
        let mut out = Vec::with_capacity(3 + text.len());
        out.extend_from_slice(&[0xef, 0xbb, 0xbf]);
        out.extend_from_slice(text.as_bytes());
        out
    } else {
        text.into_bytes()
    }
}

#[derive(Debug, Clone)]
struct RawField {
    raw: String,
    value: String,
}

#[derive(Debug, Clone)]
struct RawRow {
    fields: Vec<RawField>,
    end: String,
}

fn rows_of_csv(source: &str) -> Vec<RawRow> {
    let mut rows: Vec<RawRow> = Vec::new();
    let mut fields: Vec<RawField> = Vec::new();
    let mut value = String::new();
    let mut start_byte = 0usize;
    let mut quoted = false;
    let mut chars = source.char_indices().peekable();

    while let Some((byte_idx, ch)) = chars.next() {
        if quoted {
            if ch != '"' {
                value.push(ch);
            } else if chars.peek().is_some_and(|&(_, next_ch)| next_ch == '"') {
                value.push('"');
                chars.next();
            } else {
                quoted = false;
            }
        } else if ch == '"' && value.is_empty() {
            quoted = true;
        } else if ch == ',' {
            fields.push(RawField {
                raw: source[start_byte..byte_idx].to_owned(),
                value: std::mem::take(&mut value),
            });
            start_byte = byte_idx + 1;
        } else if ch == '\n' || ch == '\r' {
            fields.push(RawField {
                raw: source[start_byte..byte_idx].to_owned(),
                value: std::mem::take(&mut value),
            });
            let end = if ch == '\r' && chars.peek().is_some_and(|&(_, next_ch)| next_ch == '\n') {
                chars.next();
                "\r\n"
            } else if ch == '\r' {
                "\r"
            } else {
                "\n"
            };
            rows.push(RawRow {
                fields: std::mem::take(&mut fields),
                end: end.to_owned(),
            });
            start_byte = byte_idx + end.len();
        } else {
            value.push(ch);
        }
    }

    if start_byte < source.len() || !fields.is_empty() {
        fields.push(RawField {
            raw: source[start_byte..].to_owned(),
            value,
        });
        rows.push(RawRow {
            fields,
            end: String::new(),
        });
    }
    rows
}

fn same_field_cell(field: Option<&RawField>, cell: Option<&CsvCell>) -> bool {
    let text = cell.map(|c| c.text.as_str()).unwrap_or("");
    let formula = cell.and_then(|c| c.formula.as_deref());
    let value = field.map(|f| f.value.as_str()).unwrap_or("");
    if let Some(f) = formula
        && value.starts_with('=')
    {
        return normal_formula(value) == f;
    }
    value == text
}

fn same_row_cells(row: &RawRow, cells: &[CsvCell]) -> bool {
    let len = row.fields.len().max(cells.len());
    (0..len).all(|i| same_field_cell(row.fields.get(i), cells.get(i)))
}

fn filled_len<T, F: Fn(&T) -> bool>(items: &[T], is_empty: F) -> usize {
    let mut n = items.len();
    while n > 0 && is_empty(&items[n - 1]) {
        n -= 1;
    }
    n
}

fn rows_past(old: &[RawRow], cells: &[Vec<CsvCell>]) -> usize {
    let Some(last) = old.last() else {
        return cells.len();
    };
    let mut at = old.len() - 1;
    let mut most = 0usize;
    for (i, line) in cells.iter().enumerate().skip(at) {
        if same_row_cells(last, line) {
            return cells.len() - 1 - i;
        }
        let shared = last
            .fields
            .iter()
            .enumerate()
            .filter(|(col, f)| !f.value.is_empty() && same_field_cell(Some(*f), line.get(*col)))
            .count();
        if shared > most {
            most = shared;
            at = i;
        }
    }
    cells.len().saturating_sub(1 + at)
}

/// Writes `book`'s first sheet over an existing CSV text while preserving unchanged fields' raw
/// quotes and line endings, matching `@shared/sheet-csv`'s `csvOver`.
pub(crate) fn csv_over(file: &str, book: &Value) -> Result<String, &'static str> {
    let sheet = book
        .get("sheets")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let cells = csv_cells(book, sheet);

    let (bom, body) = if let Some(rest) = file.strip_prefix('\u{feff}') {
        ("\u{feff}", rest)
    } else {
        ("", file)
    };
    let rows = rows_of_csv(body);
    let is_blank = |r: &RawRow| r.fields.iter().all(|f| f.value.is_empty());
    let old_len = filled_len(&rows, is_blank);
    let old = &rows[..old_len];
    let after = &rows[old_len..];

    let kept = cells.len().saturating_sub(rows_past(old, &cells));
    let mut head = 0usize;
    while head < old.len() && head < kept && same_row_cells(&old[head], &cells[head]) {
        head += 1;
    }
    let mut tail = 0usize;
    while tail < old.len().min(kept).saturating_sub(head)
        && same_row_cells(&old[old.len() - 1 - tail], &cells[kept - 1 - tail])
    {
        tail += 1;
    }

    let file_width = old.iter().map(|r| r.fields.len()).max().unwrap_or(0);
    let file_filled = old
        .iter()
        .map(|r| filled_len(&r.fields, |f| f.value.is_empty()))
        .max()
        .unwrap_or(0);
    let width = cells.first().map(Vec::len).unwrap_or(0);
    let wider =
        (width.saturating_sub(file_width) as isize) - (file_filled.saturating_sub(width) as isize);
    let line_end = rows
        .iter()
        .find(|r| !r.end.is_empty())
        .map(|r| r.end.as_str())
        .unwrap_or("\r\n");

    let mut out_rows: Vec<RawRow> = Vec::with_capacity(cells.len() + after.len());
    for (i, line) in cells.iter().enumerate() {
        let past = i >= kept;
        let from: Option<&RawRow> = if past {
            after.get(i - kept)
        } else if i >= kept.saturating_sub(tail) {
            (i + old.len())
                .checked_sub(kept)
                .and_then(|idx| old.get(idx))
        } else if i < old.len().saturating_sub(tail) {
            old.get(i)
        } else {
            None
        };

        if let Some(fr) = from
            && is_blank(fr)
            && line.iter().all(|c| c.text.is_empty())
        {
            out_rows.push(fr.clone());
            continue;
        }

        let count = if let Some(fr) = from
            && !past
        {
            let widened = (fr.fields.len() as isize + wider).max(0) as usize;
            let line_filled = filled_len(line, |c| c.text.is_empty());
            widened.max(line_filled).max(1)
        } else {
            let widened = (file_width as isize + wider).max(0) as usize;
            let past_w = if past {
                from.map(|fr| fr.fields.len()).unwrap_or(0)
            } else {
                0
            };
            width.max(widened).max(past_w)
        };

        let mut fields = Vec::with_capacity(count);
        for col in 0..count {
            let was = from.and_then(|fr| fr.fields.get(col));
            let cell = line.get(col);
            if let Some(w) = was
                && same_field_cell(Some(w), cell)
            {
                fields.push(w.clone());
                continue;
            }
            let text = cell.map(|c| c.text.as_str()).unwrap_or("");
            let raw = csv_field(text);
            let quote = was.is_some_and(|w| w.raw.starts_with('"')) && !raw.starts_with('"');
            fields.push(RawField {
                raw: if quote { format!("\"{raw}\"") } else { raw },
                value: text.to_owned(),
            });
        }
        out_rows.push(RawRow {
            fields,
            end: from
                .map(|fr| fr.end.clone())
                .unwrap_or_else(|| line_end.to_owned()),
        });
    }

    let skip_after = cells.len().saturating_sub(kept);
    if skip_after < after.len() {
        out_rows.extend_from_slice(&after[skip_after..]);
    }
    let endless = rows.last().is_some_and(|r| r.end.is_empty());
    let total = out_rows.len();
    let mut result = String::from(bom);
    for (i, row) in out_rows.iter().enumerate() {
        for (c_idx, f) in row.fields.iter().enumerate() {
            if c_idx > 0 {
                result.push(',');
            }
            result.push_str(&f.raw);
        }
        let end = if i + 1 == total && endless {
            ""
        } else if !row.end.is_empty() {
            row.end.as_str()
        } else {
            line_end
        };
        result.push_str(end);
    }
    Ok(result)
}
