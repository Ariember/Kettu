//! Pure-Rust canvas operations (`canvasOps`) and legacy multi-page canvas splitting (`canvasConvert`).
//!
//! Mirrors `src/shared/canvas-doc.ts` (`applyCanvasOps`, `placePages`, `stringifyCanvasDoc`)
//! and `src/shared/canvas-legacy.ts` (`splitLegacyCanvas`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use super::html::{StartTag, each_start_tag};
use super::parse::safe_i64;
use super::types::*;
use super::validate::parse_canvas_doc_validate;

const CANVAS_FORMAT: i64 = 1;
const PAGE_GAP: f64 = 48.0;
const ROW_PAGES: usize = 6;
const ROW_GAP: f64 = 220.0;
const PAGE_MIN: f64 = 64.0;
const PAGE_MAX: f64 = 8_000.0;
const DEFAULT_PAGE_W: f64 = 1280.0;
const DEFAULT_PAGE_H: f64 = 800.0;
const CANVAS_MAX_CHARS: usize = 5 * 1024 * 1024;
const CANVAS_MAX_CANVASES: usize = 50;
const CANVAS_MAX_PAGES: usize = 500;
const CANVAS_MAX_NOTES: usize = 5_000;

const SETTABLE_CANVAS: &[&str] = &["name"];
const SETTABLE_PAGE: &[&str] = &["name", "file", "x", "y", "width", "height", "locked"];
const SETTABLE_NOTE: &[&str] = &[
    "color", "locked", "x", "y", "text", "size", "width", "done", "points", "marker", "x1", "y1",
    "x2", "y2", "from", "to",
];

fn attr_value<'a>(tag: &'a StartTag, name: &str) -> Option<&'a str> {
    tag.attributes
        .iter()
        .find(|a| a.name == name)
        .map(|a| a.value.as_deref().unwrap_or(""))
}

fn parse_page_size(tag: &StartTag) -> (f64, f64) {
    let Some(raw) = attr_value(tag, "data-page-size") else {
        return (DEFAULT_PAGE_W, DEFAULT_PAGE_H);
    };
    let trimmed = raw.trim();
    let sep_pos = trimmed.find(|c: char| c == 'x' || c == 'X' || c == '\u{00d7}');
    let Some(idx) = sep_pos else {
        return (DEFAULT_PAGE_W, DEFAULT_PAGE_H);
    };
    let sep_len = trimmed[idx..].chars().next().map_or(1, char::len_utf8);
    let left = trimmed[..idx].trim();
    let right = trimmed[idx + sep_len..].trim();
    if left.is_empty()
        || right.is_empty()
        || left.len() > 5
        || right.len() > 5
        || !left.bytes().all(|b| b.is_ascii_digit())
        || !right.bytes().all(|b| b.is_ascii_digit())
    {
        return (DEFAULT_PAGE_W, DEFAULT_PAGE_H);
    }
    let Ok(w) = left.parse::<f64>() else {
        return (DEFAULT_PAGE_W, DEFAULT_PAGE_H);
    };
    let Ok(h) = right.parse::<f64>() else {
        return (DEFAULT_PAGE_W, DEFAULT_PAGE_H);
    };
    (w.clamp(PAGE_MIN, PAGE_MAX), h.clamp(PAGE_MIN, PAGE_MAX))
}

const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

fn element_end(html: &str, tag: &StartTag) -> Option<usize> {
    if VOID_ELEMENTS.contains(&tag.name.as_str()) {
        return Some(tag.end);
    }
    let bytes = html.as_bytes();
    let n = bytes.len();
    let open_prefix = format!("<{}", tag.name);
    let close_prefix = format!("</{}", tag.name);
    let mut depth = 1usize;
    let mut i = tag.end;
    while i < n {
        let rel = html[i..].find('<')?;
        let lt = i + rel;
        if html[lt..].starts_with("<!--") {
            let end_rel = html[lt + 4..].find("-->")?;
            i = lt + 4 + end_rel + 3;
            continue;
        }
        if lt + close_prefix.len() < n
            && bytes[lt..lt + close_prefix.len()].eq_ignore_ascii_case(close_prefix.as_bytes())
        {
            let after = bytes[lt + close_prefix.len()];
            if matches!(after, b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/') {
                let end_rel = html[lt + close_prefix.len()..].find('>')?;
                let end = lt + close_prefix.len() + end_rel + 1;
                depth -= 1;
                if depth == 0 {
                    return Some(end);
                }
                i = end;
                continue;
            }
        }
        if lt + open_prefix.len() < n
            && bytes[lt..lt + open_prefix.len()].eq_ignore_ascii_case(open_prefix.as_bytes())
        {
            let after = bytes[lt + open_prefix.len()];
            if matches!(after, b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/') {
                let end_rel = html[lt + open_prefix.len()..].find('>')?;
                let end = lt + open_prefix.len() + end_rel + 1;
                depth += 1;
                i = end;
                continue;
            }
        }
        i = lt + 1;
    }
    None
}

fn direct_children(html: &str, tags: &[StartTag], from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = from;
    for (idx, tag) in tags.iter().enumerate() {
        if tag.start < at {
            continue;
        }
        if tag.start >= to {
            break;
        }
        let end = element_end(html, tag).unwrap_or(to);
        out.push((idx, end));
        at = end;
    }
    out
}

fn slug_name(name: &str, n: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.to_lowercase().nfkd() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let capped: String = trimmed.chars().take(48).collect();
    let capped = capped.trim_end_matches('-');
    if capped.is_empty() {
        format!("page-{n}")
    } else {
        capped.to_owned()
    }
}

/// Splits a legacy multi-page `index.html` into a `canvas.json` document and one HTML file per
/// page, preserving the `<head>` and any shared `<style>` / `<script>` tags inside `<body>`.
pub(crate) fn split_legacy_canvas(
    html: &str,
) -> Result<(Value, Vec<(String, Vec<u8>)>, usize), &'static str> {
    let mut tags = Vec::new();
    each_start_tag(html, |t| {
        tags.push(t);
        true
    });
    let Some(body_idx) = tags.iter().position(|t| t.name == "body") else {
        return Err("invalid_request");
    };
    let body = &tags[body_idx];
    let body_end = element_end(html, body).unwrap_or(html.len());
    let body_close_start = html[body.end..body_end]
        .to_ascii_lowercase()
        .rfind("</body")
        .map(|rel| body.end + rel)
        .unwrap_or(body_end);

    struct LegacyPage {
        tag_idx: usize,
        end: usize,
        group: Option<(Option<String>, usize)>,
    }

    let mut pages = Vec::new();
    let mut groups = 0usize;
    let mut shared_assets = String::new();
    for (c_idx, c_end) in direct_children(html, &tags, body.end, body_close_start) {
        let tag = &tags[c_idx];
        if attr_value(tag, "data-page").is_some() {
            pages.push(LegacyPage {
                tag_idx: c_idx,
                end: c_end,
                group: None,
            });
        } else if let Some(grp_attr) = attr_value(tag, "data-page-group") {
            groups += 1;
            let title = grp_attr.trim();
            let grp = (
                if title.is_empty() {
                    None
                } else {
                    Some(title.to_owned())
                },
                groups,
            );
            for (inner_idx, inner_end) in direct_children(html, &tags, tag.end, c_end) {
                if attr_value(&tags[inner_idx], "data-page").is_some() {
                    pages.push(LegacyPage {
                        tag_idx: inner_idx,
                        end: inner_end,
                        group: Some(grp.clone()),
                    });
                }
            }
        } else if matches!(tag.name.as_str(), "style" | "script" | "link") {
            shared_assets.push_str(&html[tag.start..c_end]);
            shared_assets.push('\n');
        }
    }

    if pages.len() < 2 {
        return Err("operation_restricted");
    }

    let head_prefix = &html[..body.end];
    let body_suffix = &html[body_close_start..];

    let mut canvases: Vec<Value> = Vec::new();
    let mut canvas_by_group: HashMap<usize, String> = HashMap::new();
    let mut default_canvas_id: Option<String> = None;

    for lp in &pages {
        if let Some((ref title, gnum)) = lp.group {
            canvas_by_group.entry(gnum).or_insert_with(|| {
                let cid = format!("canvas-{gnum}");
                let cname = title.clone().unwrap_or_else(|| format!("Page {gnum}"));
                canvases.push(json!({ "id": cid, "name": cname }));
                cid
            });
        } else if default_canvas_id.is_none() {
            let cid = "canvas-1".to_owned();
            canvases.push(json!({ "id": cid, "name": "Page 1" }));
            default_canvas_id = Some(cid);
        }
    }
    if canvases.is_empty() {
        canvases.push(json!({ "id": "canvas-1", "name": "Page 1" }));
    }

    let mut used_files: HashSet<String> = HashSet::new();
    let mut canvas_pages: Vec<Value> = Vec::new();
    let mut out_files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut per_canvas_row: HashMap<String, (usize, f64, f64, f64)> = HashMap::new();

    for (idx, lp) in pages.iter().enumerate() {
        let num = idx + 1;
        let tag = &tags[lp.tag_idx];
        let raw_name = attr_value(tag, "data-page").unwrap_or("").trim();
        let page_name = if raw_name.is_empty() {
            format!("Page {num}")
        } else {
            raw_name.chars().take(120).collect()
        };
        let (width, height) = parse_page_size(tag);
        let canvas_id = match lp.group {
            Some((_, gnum)) => canvas_by_group[&gnum].clone(),
            None => default_canvas_id
                .clone()
                .unwrap_or_else(|| "canvas-1".to_owned()),
        };

        let base_slug = slug_name(&page_name, num);
        let mut file_name = format!("{base_slug}.html");
        let mut suffix = 2usize;
        while file_name == ARTIFACT_ENTRY || !used_files.insert(file_name.to_ascii_lowercase()) {
            file_name = format!("{base_slug}-{suffix}.html");
            suffix += 1;
        }

        let state = per_canvas_row
            .entry(canvas_id.clone())
            .or_insert((0, 0.0, 0.0, 0.0));
        if state.0 >= ROW_PAGES {
            state.0 = 0;
            state.1 = 0.0;
            state.2 += state.3 + ROW_GAP;
            state.3 = 0.0;
        }
        let px = state.1;
        let py = state.2;
        state.0 += 1;
        state.1 += width + PAGE_GAP;
        state.3 = state.3.max(height);

        let page_id = format!("page-{num}");
        canvas_pages.push(json!({
            "id": page_id,
            "canvas": canvas_id,
            "name": page_name,
            "file": file_name,
            "x": px.round(),
            "y": py.round(),
            "width": width.round(),
            "height": height.round(),
            "locked": false,
        }));

        let snippet = &html[tag.start..lp.end];
        let mut page_doc = String::with_capacity(
            head_prefix.len() + snippet.len() + shared_assets.len() + body_suffix.len() + 32,
        );
        page_doc.push_str(head_prefix);
        page_doc.push('\n');
        page_doc.push_str(snippet);
        if !shared_assets.is_empty() {
            page_doc.push('\n');
            page_doc.push_str(&shared_assets);
        }
        page_doc.push_str(body_suffix);
        out_files.push((file_name, page_doc.into_bytes()));
    }

    let doc = json!({
        "format": CANVAS_FORMAT,
        "canvases": canvases,
        "pages": canvas_pages,
        "notes": [],
    });
    let doc_text = format!(
        "{}\n",
        serde_json::to_string_pretty(&doc).map_err(|_| "request_failed")?
    );
    let mut avail: HashSet<String> = out_files.iter().map(|(p, _)| p.clone()).collect();
    avail.insert(CANVAS_FILE.to_owned());
    let page_count = parse_canvas_doc_validate(&doc_text, &avail).map_err(|_| "request_failed")?;
    out_files.push((CANVAS_FILE.to_owned(), doc_text.into_bytes()));
    Ok((doc, out_files, page_count))
}

fn find_in_doc(doc: &Map<String, Value>, key: &str) -> Option<(&'static str, usize)> {
    if let Some(arr) = doc.get("canvases").and_then(Value::as_array)
        && let Some(idx) = arr
            .iter()
            .position(|c| c.get("id").and_then(Value::as_str) == Some(key))
    {
        return Some(("canvas", idx));
    }
    if let Some(arr) = doc.get("pages").and_then(Value::as_array)
        && let Some(idx) = arr
            .iter()
            .position(|p| p.get("id").and_then(Value::as_str) == Some(key))
    {
        return Some(("page", idx));
    }
    if let Some(arr) = doc.get("notes").and_then(Value::as_array)
        && let Some(idx) = arr
            .iter()
            .position(|n| n.get("id").and_then(Value::as_str) == Some(key))
    {
        return Some(("note", idx));
    }
    None
}

fn place_unplaced_page(doc: &Map<String, Value>, page: &mut Map<String, Value>) {
    let has_x = page.get("x").and_then(Value::as_f64).is_some();
    let has_y = page.get("y").and_then(Value::as_f64).is_some();
    if has_x && has_y {
        return;
    }
    let target_canvas = page.get("canvas").and_then(Value::as_str).unwrap_or("");
    let mut right = f64::NEG_INFINITY;
    let mut top = f64::INFINITY;
    if let Some(pages) = doc.get("pages").and_then(Value::as_array) {
        for p in pages {
            if p.get("canvas").and_then(Value::as_str) == Some(target_canvas)
                && let (Some(px), Some(py), Some(pw)) = (
                    p.get("x").and_then(Value::as_f64),
                    p.get("y").and_then(Value::as_f64),
                    p.get("width").and_then(Value::as_f64),
                )
            {
                right = right.max(px + pw);
                top = top.min(py);
            }
        }
    }
    let (nx, ny) = if right.is_finite() && top.is_finite() {
        (right + PAGE_GAP, top)
    } else {
        (0.0, 0.0)
    };
    page.insert("x".into(), json!(nx));
    page.insert("y".into(), json!(ny));
    if !page.contains_key("width") {
        page.insert("width".into(), json!(DEFAULT_PAGE_W));
    }
    if !page.contains_key("height") {
        page.insert("height".into(), json!(DEFAULT_PAGE_H));
    }
    if !page.contains_key("locked") {
        page.insert("locked".into(), json!(false));
    }
}

/// Applies `CanvasOp[]` to `canvas.json` matching `applyCanvasOps` in `src/shared/canvas-doc.ts`.
pub(crate) fn apply_canvas_ops_to_doc(
    current_json: &str,
    ops: &[Value],
    available_files: &HashSet<String>,
) -> Result<(String, Value, usize), &'static str> {
    let mut val: Value = serde_json::from_str(current_json).map_err(|_| "invalid_request")?;
    let doc = val.as_object_mut().ok_or("invalid_request")?;
    doc.insert("format".into(), json!(CANVAS_FORMAT));
    if !doc.get("canvases").is_some_and(Value::is_array) {
        doc.insert(
            "canvases".into(),
            json!([{ "id": "canvas-1", "name": "Page 1" }]),
        );
    }
    if !doc.get("pages").is_some_and(Value::is_array) {
        doc.insert("pages".into(), json!([]));
    }
    if !doc.get("notes").is_some_and(Value::is_array) {
        doc.insert("notes".into(), json!([]));
    }

    for op_val in ops {
        let op_obj = op_val.as_object().ok_or("invalid_request")?;
        let op_kind = op_obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        match op_kind {
            "add" => {
                if !op_obj.keys().all(|k| matches!(k.as_str(), "op" | "object")) {
                    return Err("invalid_request");
                }
                let raw_obj = op_obj
                    .get("object")
                    .and_then(Value::as_object)
                    .ok_or("invalid_request")?;
                let obj_type = raw_obj
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if !matches!(obj_type, "canvas" | "page" | "note") {
                    return Err("invalid_request");
                }
                let mut item = raw_obj.clone();
                item.remove("type");
                let oid = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_canvas_page_id(s))
                    .ok_or("invalid_request")?
                    .to_owned();
                if find_in_doc(doc, &oid).is_some() {
                    return Err("invalid_request");
                }
                if obj_type != "canvas" && !item.contains_key("canvas") {
                    let canvases = doc.get("canvases").and_then(Value::as_array);
                    if let Some(arr) = canvases
                        && arr.len() == 1
                        && let Some(cid) = arr[0].get("id").and_then(Value::as_str)
                    {
                        item.insert("canvas".into(), json!(cid));
                    }
                }
                match obj_type {
                    "canvas" => {
                        doc.get_mut("canvases")
                            .and_then(Value::as_array_mut)
                            .ok_or("invalid_request")?
                            .push(Value::Object(item));
                    }
                    "page" => {
                        place_unplaced_page(doc, &mut item);
                        doc.get_mut("pages")
                            .and_then(Value::as_array_mut)
                            .ok_or("invalid_request")?
                            .push(Value::Object(item));
                    }
                    "note" => {
                        if !item.contains_key("color") {
                            item.insert("color".into(), json!("ink"));
                        }
                        if !item.contains_key("locked") {
                            item.insert("locked".into(), json!(false));
                        }
                        if !item.contains_key("by") {
                            item.insert("by".into(), Value::Null);
                        }
                        doc.get_mut("notes")
                            .and_then(Value::as_array_mut)
                            .ok_or("invalid_request")?
                            .push(Value::Object(item));
                    }
                    _ => return Err("invalid_request"),
                }
            }
            "set" => {
                if !op_obj
                    .keys()
                    .all(|k| matches!(k.as_str(), "op" | "id" | "key" | "value"))
                {
                    return Err("invalid_request");
                }
                let oid = op_obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_canvas_page_id(s))
                    .ok_or("invalid_request")?;
                let key = op_obj
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                let val_next = op_obj.get("value").cloned().ok_or("invalid_request")?;
                let Some((kind, idx)) = find_in_doc(doc, oid) else {
                    continue;
                };
                let allowed = match kind {
                    "canvas" => SETTABLE_CANVAS,
                    "page" => SETTABLE_PAGE,
                    _ => SETTABLE_NOTE,
                };
                if !allowed.contains(&key) {
                    return Err("invalid_request");
                }
                if kind == "page" && matches!(key, "x" | "y") && val_next.is_null() {
                    return Err("invalid_request");
                }
                let list_key = match kind {
                    "canvas" => "canvases",
                    "page" => "pages",
                    _ => "notes",
                };
                if let Some(item) = doc
                    .get_mut(list_key)
                    .and_then(Value::as_array_mut)
                    .and_then(|arr| arr.get_mut(idx))
                    .and_then(Value::as_object_mut)
                {
                    item.insert(key.to_owned(), val_next);
                }
            }
            "remove" => {
                if !op_obj.keys().all(|k| matches!(k.as_str(), "op" | "id")) {
                    return Err("invalid_request");
                }
                let oid = op_obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_canvas_page_id(s))
                    .ok_or("invalid_request")?;
                let Some((kind, _)) = find_in_doc(doc, oid) else {
                    continue;
                };
                match kind {
                    "canvas" => {
                        if let Some(arr) = doc.get_mut("canvases").and_then(Value::as_array_mut) {
                            arr.retain(|c| c.get("id").and_then(Value::as_str) != Some(oid));
                        }
                        if let Some(arr) = doc.get_mut("pages").and_then(Value::as_array_mut) {
                            arr.retain(|p| p.get("canvas").and_then(Value::as_str) != Some(oid));
                        }
                        if let Some(arr) = doc.get_mut("notes").and_then(Value::as_array_mut) {
                            arr.retain(|n| n.get("canvas").and_then(Value::as_str) != Some(oid));
                        }
                    }
                    "page" => {
                        if let Some(arr) = doc.get_mut("pages").and_then(Value::as_array_mut) {
                            arr.retain(|p| p.get("id").and_then(Value::as_str) != Some(oid));
                        }
                        if let Some(arr) = doc.get_mut("notes").and_then(Value::as_array_mut) {
                            for n in arr.iter_mut() {
                                if let Some(no) = n.as_object_mut() {
                                    if no.get("from").and_then(Value::as_str) == Some(oid) {
                                        no.insert("from".into(), Value::Null);
                                    }
                                    if no.get("to").and_then(Value::as_str) == Some(oid) {
                                        no.insert("to".into(), Value::Null);
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        if let Some(arr) = doc.get_mut("notes").and_then(Value::as_array_mut) {
                            arr.retain(|n| n.get("id").and_then(Value::as_str) != Some(oid));
                        }
                    }
                }
            }
            "order" => {
                if !op_obj
                    .keys()
                    .all(|k| matches!(k.as_str(), "op" | "id" | "index"))
                {
                    return Err("invalid_request");
                }
                let oid = op_obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_canvas_page_id(s))
                    .ok_or("invalid_request")?;
                let index = op_obj
                    .get("index")
                    .and_then(safe_i64)
                    .filter(|&i| i >= 0)
                    .ok_or("invalid_request")? as usize;
                let Some((kind, cur_idx)) = find_in_doc(doc, oid) else {
                    continue;
                };
                if kind != "page" && kind != "note" {
                    continue;
                }
                let list_key = if kind == "page" { "pages" } else { "notes" };
                if let Some(arr) = doc.get_mut(list_key).and_then(Value::as_array_mut) {
                    let item = arr.remove(cur_idx);
                    let target = index.min(arr.len());
                    arr.insert(target, item);
                }
            }
            _ => return Err("invalid_request"),
        }
    }

    let c_len = doc
        .get("canvases")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let p_len = doc
        .get("pages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let n_len = doc
        .get("notes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if c_len == 0
        || c_len > CANVAS_MAX_CANVASES
        || p_len > CANVAS_MAX_PAGES
        || n_len > CANVAS_MAX_NOTES
    {
        return Err("invalid_request");
    }

    let serialized = format!(
        "{}\n",
        serde_json::to_string_pretty(&val).map_err(|_| "request_failed")?
    );
    if utf16_len(&serialized) > CANVAS_MAX_CHARS {
        return Err("text_too_long");
    }
    let page_count =
        parse_canvas_doc_validate(&serialized, available_files).map_err(|_| "invalid_request")?;
    Ok((serialized, val, page_count))
}
