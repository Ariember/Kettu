use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};

use super::types::*;

#[derive(Debug, Clone)]
pub(crate) struct ParsedCommentAnchorInput {
    pub(crate) offset: Option<i64>,
    pub(crate) tag: Option<String>,
    pub(crate) text: String,
    pub(crate) page_number: Option<i64>,
    pub(crate) page_name: Option<String>,
    pub(crate) page_file: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SentCommentRef {
    pub(crate) n: i64,
    pub(crate) created_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub(crate) struct SentThreadScope {
    pub(crate) thread_id: String,
    pub(crate) comments: Vec<SentCommentRef>,
}

#[derive(Debug, Clone)]
pub(crate) enum ParamValue {
    Bool(bool),
    Number(f64),
    String(String),
}

#[derive(Debug, Clone)]
pub(crate) enum ParsedRequest {
    List,
    Hidden,
    Read {
        id: String,
        version: Option<i64>,
        mark_seen: bool,
    },
    Rename {
        id: String,
        title: String,
    },
    Trash {
        id: String,
    },
    Erase {
        id: String,
    },
    Restore {
        id: String,
    },
    RestoreVersion {
        id: String,
        version: i64,
        base_version: i64,
    },
    Watch {
        id: String,
    },
    Unwatch {
        id: String,
    },
    View {
        id: String,
        page: Option<String>,
    },
    Position {
        id: String,
    },
    KeepPosition {
        id: String,
        position: Value,
    },
    Comments {
        id: String,
    },
    Comment {
        id: String,
        body: String,
        anchor: Option<ParsedCommentAnchorInput>,
    },
    Reply {
        id: String,
        thread_id: String,
        body: String,
    },
    Resolve {
        id: String,
        thread_id: String,
        resolved: bool,
    },
    DeleteComment {
        id: String,
        thread_id: String,
    },
    DeleteCommentMessage {
        id: String,
        thread_id: String,
        comment_n: i64,
    },
    Repin {
        id: String,
        thread_id: String,
        anchor: ParsedCommentAnchorInput,
    },
    MarkSent {
        id: String,
        thread_ids: Vec<String>,
        session_id: String,
        sent_comments: Option<Vec<SentThreadScope>>,
    },
    SaveToProject {
        id: String,
        version: i64,
        path: String,
        sync: bool,
        replace: bool,
    },
    StopSync {
        id: String,
        version: Option<i64>,
        project_file: Option<String>,
    },
    OfficeSummary {
        project_path: String,
        path: String,
    },
    OpenOfficeFile {
        project_path: String,
        path: String,
        sync: bool,
    },
    SaveBack {
        id: String,
        version: i64,
        sync: Option<bool>,
        ask: Option<bool>,
        replace: bool,
    },
    InspectHtml {
        id: String,
        version: i64,
        path: String,
    },
    SetParams {
        id: String,
        base_version: i64,
        path: String,
        values: BTreeMap<String, ParamValue>,
    },
    EditElement {
        id: String,
        base_version: i64,
        path: String,
        offset: i64,
        style: Option<BTreeMap<String, String>>,
        text: Option<String>,
    },
    CanvasOps {
        id: String,
        ops: Vec<Value>,
        client: String,
        client_seq: i64,
    },
    CanvasConvert {
        id: String,
    },
    Runtime {
        artifact_id: String,
        message: Value,
        stream: Option<String>,
    },
    WriteContent {
        id: String,
        base_version: i64,
        text: String,
    },
    Consent {
        request_id: String,
        allow: bool,
    },
    Consents,
    RevokeConsent {
        id: String,
    },
    Export {
        id: String,
        version: i64,
        format: String,
        sheet: Option<i64>,
    },
    Image {
        id: String,
        version: i64,
        path: String,
    },
    OpenFrame {
        id: String,
        inline: bool,
        prefer_static: bool,
        version: Option<i64>,
        path: Option<String>,
        theme: String,
        locale: String,
        legacy_page: Option<(i64, i64)>,
    },
    ReadFile {
        id: String,
        version: i64,
        path: String,
    },
    Import {
        path: String,
        project: Option<String>,
    },
    PrepareCapture {
        id: String,
        thread: bool,
        version: Option<i64>,
        path: Option<String>,
        theme: String,
        locale: String,
        width: Option<i64>,
        height: Option<i64>,
        legacy_page: Option<(i64, i64)>,
    },
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

pub(crate) fn safe_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&n) {
            return Some(n);
        }
        return None;
    }
    if let Some(n) = value.as_u64() {
        if n <= MAX_SAFE_INT as u64 {
            return Some(n as i64);
        }
        return None;
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= -(MAX_SAFE_INT as f64)
        && f <= MAX_SAFE_INT as f64
    {
        return Some(f as i64);
    }
    None
}

fn parse_artifact_id_val(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_artifact_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_thread_id_val(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_thread_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_version_val(val: Option<&Value>) -> Result<i64, &'static str> {
    let n = val.and_then(safe_i64).ok_or("invalid_request")?;
    if !(1..=MAX_VERSION).contains(&n) {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_comment_anchor_input(
    val: Option<&Value>,
) -> Result<Option<ParsedCommentAnchorInput>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let obj = v.as_object().ok_or("invalid_request")?;
    check_allowed_keys(
        obj,
        &[
            "offset",
            "tag",
            "text",
            "pageNumber",
            "pageName",
            "pageFile",
        ],
    )?;

    let offset = match obj.get("offset") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let n = safe_i64(raw).ok_or("invalid_request")?;
            if !(0..=MAX_OFFSET).contains(&n) {
                return Err("invalid_request");
            }
            Some(n)
        }
    };

    let tag = match obj.get("tag") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let s = raw.as_str().ok_or("invalid_request")?;
            if !is_element_tag(s) {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };

    let text = match obj.get("text") {
        None | Some(Value::Null) => String::new(),
        Some(raw) => {
            let s = raw.as_str().ok_or("invalid_request")?;
            if has_control_chars(s) || longer_codepoints(s, SNIPPET_CHARS) {
                return Err("invalid_request");
            }
            snippet(s, SNIPPET_CHARS)
        }
    };

    let page_number = match obj.get("pageNumber") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let n = safe_i64(raw).ok_or("invalid_request")?;
            if !(1..=9_999).contains(&n) {
                return Err("invalid_request");
            }
            Some(n)
        }
    };

    let page_name = match obj.get("pageName") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let s = raw.as_str().ok_or("invalid_request")?;
            if has_control_chars(s) || longer_codepoints(s, MAX_PAGE_NAME_CHARS) {
                return Err("invalid_request");
            }
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    if page_number.is_none() && page_name.is_some() {
        return Err("invalid_request");
    }

    let page_file = match obj.get("pageFile") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let s = raw.as_str().ok_or("invalid_path")?;
            if has_control_chars(s)
                || s.is_empty()
                || utf16_len(s) > 200
                || s.starts_with('/')
                || s.contains('\\')
                || s.split('/')
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..")
                || !is_html_path(s)
            {
                return Err("invalid_path");
            }
            Some(s.to_owned())
        }
    };

    Ok(Some(ParsedCommentAnchorInput {
        offset,
        tag,
        text,
        page_number,
        page_name,
        page_file,
    }))
}

fn parse_safe_image_path(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_path")?;
    if s.is_empty()
        || utf16_len(s) > 260
        || has_control_chars(s)
        || s.contains('\\')
        || s.starts_with('/')
        || s.split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        || !is_image_path(s)
    {
        return Err("invalid_path");
    }
    Ok(s.to_owned())
}

fn parse_safe_html_path(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_path")?;
    if s.is_empty()
        || utf16_len(s) > 260
        || has_control_chars(s)
        || s.starts_with('/')
        || s.contains('\\')
        || s.split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        || !is_html_path(s)
    {
        return Err("invalid_path");
    }
    Ok(s.to_owned())
}

fn parse_office_file_path(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_path")?;
    if has_control_chars(s) {
        return Err("invalid_path");
    }
    let trimmed = s.trim();
    if trimmed.is_empty() || office_file_problem(trimmed).is_some() {
        return Err("invalid_path");
    }
    Ok(normalize_project_file(trimmed))
}

fn parse_set_params_values(
    val: Option<&Value>,
) -> Result<BTreeMap<String, ParamValue>, &'static str> {
    let obj = val.and_then(Value::as_object).ok_or("invalid_request")?;
    if obj.is_empty() || obj.len() > PARAMS_MAX {
        return Err("invalid_request");
    }
    let mut out = BTreeMap::new();
    for (name, raw) in obj {
        if !is_param_name(name) {
            return Err("invalid_request");
        }
        if let Some(b) = raw.as_bool() {
            out.insert(name.clone(), ParamValue::Bool(b));
        } else if let Some(n) = raw.as_f64() {
            if !n.is_finite() {
                return Err("invalid_request");
            }
            out.insert(name.clone(), ParamValue::Number(n));
        } else if let Some(s) = raw.as_str() {
            if utf16_len(s) > 200 || has_control_chars(s) {
                return Err("invalid_request");
            }
            out.insert(name.clone(), ParamValue::String(s.to_owned()));
        } else {
            return Err("invalid_request");
        }
    }
    Ok(out)
}

fn is_hex_color(v: &str) -> bool {
    let bytes = v.as_bytes();
    if bytes.first() != Some(&b'#') {
        return false;
    }
    let rest = &bytes[1..];
    (rest.len() == 6 || rest.len() == 8)
        && rest
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

fn is_px_value(v: &str) -> bool {
    let Some(num) = v.strip_suffix("px") else {
        return false;
    };
    let mut parts = num.split('.');
    let int_part = match parts.next() {
        Some(p) if !p.is_empty() => p,
        _ => return false,
    };
    let frac_part = parts.next();
    if parts.next().is_some() {
        return false;
    }
    let int_ok = if int_part == "0" {
        true
    } else {
        let bytes = int_part.as_bytes();
        bytes.len() <= 4
            && matches!(bytes[0], b'1'..=b'9')
            && bytes[1..].iter().all(u8::is_ascii_digit)
    };
    if !int_ok {
        return false;
    }
    if let Some(frac) = frac_part {
        if frac.is_empty() || frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

pub(crate) fn is_editable_style_value(prop: &str, v: &str) -> bool {
    match prop {
        "color" | "background-color" => is_hex_color(v),
        "font-size" => is_px_value(v) && v[..v.len() - 2].parse::<f64>().is_ok_and(|n| n >= 1.0),
        "font-weight" => {
            let b = v.as_bytes();
            b.len() == 3 && matches!(b[0], b'1'..=b'9') && b[1] == b'0' && b[2] == b'0'
        }
        "text-align" => TEXT_ALIGNS.contains(&v),
        "padding" => {
            let parts: Vec<&str> = v.split(' ').collect();
            (1..=4).contains(&parts.len()) && parts.iter().all(|p| is_px_value(p))
        }
        "border-radius" => is_px_value(v),
        _ => false,
    }
}

pub(crate) fn checked_style(val: &Value) -> Option<BTreeMap<String, String>> {
    let obj = val.as_object()?;
    let mut style = BTreeMap::new();
    for (prop, raw) in obj {
        let v = raw.as_str()?;
        if !is_editable_style_value(prop, v) {
            return None;
        }
        style.insert(prop.clone(), v.to_owned());
    }
    Some(style)
}

fn parse_edit_element_change(
    raw_style: Option<&Value>,
    raw_text: Option<&Value>,
) -> Result<(Option<BTreeMap<String, String>>, Option<String>), &'static str> {
    let style = match raw_style {
        None | Some(Value::Null) => None,
        Some(v) => Some(checked_style(v).ok_or("invalid_request")?),
    };
    let text = match raw_text {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if utf16_len(s) > EDIT_TEXT_CHARS || has_disallowed_multiline_chars(s) {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    let style = style.filter(|m| !m.is_empty());
    if style.is_none() && text.is_none() {
        return Err("invalid_request");
    }
    Ok((style, text))
}

fn parse_sent_comments_input(
    raw: Option<&Value>,
    allowed_thread_ids: &HashSet<String>,
) -> Result<Option<Vec<SentThreadScope>>, &'static str> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let arr = val.as_array().ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > MAX_SENT_THREADS {
        return Err("invalid_request");
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry.as_object().ok_or("invalid_request")?;
        let tid = parse_thread_id_val(obj.get("threadId"))?;
        if !allowed_thread_ids.contains(&tid) || !seen.insert(tid.clone()) {
            return Err("invalid_request");
        }
        let raw_comments = obj
            .get("comments")
            .and_then(Value::as_array)
            .ok_or("invalid_request")?;
        if raw_comments.len() > MAX_COMMENTS_PER_THREAD {
            return Err("invalid_request");
        }
        let mut comments = Vec::with_capacity(raw_comments.len());
        for item in raw_comments {
            let item_obj = item.as_object().ok_or("invalid_request")?;
            let n = item_obj
                .get("n")
                .and_then(safe_i64)
                .ok_or("invalid_request")?;
            if !(0..=100_000).contains(&n) {
                return Err("invalid_request");
            }
            let created_at = match item_obj.get("createdAt") {
                None => None,
                Some(raw_c) => {
                    let c = safe_i64(raw_c).ok_or("invalid_request")?;
                    if c < 0 {
                        return Err("invalid_request");
                    }
                    Some(c)
                }
            };
            comments.push(SentCommentRef { n, created_at });
        }
        out.push(SentThreadScope {
            thread_id: tid,
            comments,
        });
    }
    Ok(Some(out))
}

fn is_slug(s: &str) -> bool {
    let count = s.chars().count();
    if count == 0 || count > 120 {
        return false;
    }
    s.chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn is_sheet_name(s: &str) -> bool {
    let len = utf16_len(s);
    if len == 0 || len > 31 || s.trim().is_empty() || s.starts_with('\'') || s.ends_with('\'') {
        return false;
    }
    !s.chars()
        .any(|c| c.is_control() || matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':'))
}

fn parse_cell_address_parts(addr: &str) -> Option<(u32, u32)> {
    let bytes = addr.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_uppercase() {
        i += 1;
    }
    if i == 0 || i > 3 || i == bytes.len() {
        return None;
    }
    let digits = &addr[i..];
    if digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) || digits.starts_with('0') {
        return None;
    }
    let mut col = 0u32;
    for &b in &bytes[..i] {
        col = col * 26 + u32::from(b - b'A' + 1);
    }
    let row: u32 = digits.parse().ok()?;
    if col == 0 || col > 256 || row == 0 || row > 10_000 {
        return None;
    }
    Some((col, row))
}

fn is_valid_sheet_range(range: &str) -> bool {
    if !range
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':')
    {
        return false;
    }
    let mut parts = range.split(':');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some((c1, r1)) = parse_cell_address_parts(first) else {
        return false;
    };
    match parts.next() {
        None => true,
        Some(second) => {
            if parts.next().is_some() {
                return false;
            }
            parse_cell_address_parts(second).is_some_and(|(c2, r2)| c1 <= c2 && r1 <= r2)
        }
    }
}

pub(crate) fn parse_artifact_position(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let place_obj = obj.get("place")?.as_object()?;
    let kind = place_obj.get("kind")?.as_str()?;

    let clean_place = match kind {
        "page" => {
            let id = place_obj.get("id")?.as_str()?;
            if !is_diagram_id(id) {
                return None;
            }
            json!({ "kind": "page", "id": id })
        }
        "frame" => {
            let id = place_obj.get("id")?.as_str()?;
            if !is_canvas_page_id(id) {
                return None;
            }
            json!({ "kind": "frame", "id": id })
        }
        "file" => {
            let path = place_obj.get("path")?.as_str()?;
            if artifact_path_problem(path).is_some() || !is_html_path(path) {
                return None;
            }
            json!({ "kind": "file", "path": path })
        }
        "section" => {
            let slug = place_obj.get("slug")?.as_str()?;
            if !is_slug(slug) {
                return None;
            }
            let mut m = Map::new();
            m.insert("kind".into(), json!("section"));
            m.insert("slug".into(), json!(slug));
            if let Some(p_val) = place_obj.get("paragraph")
                && !p_val.is_null()
            {
                let p_obj = p_val.as_object()?;
                let number = safe_i64(p_obj.get("number")?)?;
                if !(1..=100_000).contains(&number) {
                    return None;
                }
                let p_slug = match p_obj.get("slug") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => {
                        if !is_slug(s) {
                            return None;
                        }
                        Some(s.clone())
                    }
                    _ => return None,
                };
                m.insert(
                    "paragraph".into(),
                    json!({ "number": number, "slug": p_slug }),
                );
            }
            Value::Object(m)
        }
        "slide" => {
            let number = safe_i64(place_obj.get("number")?)?;
            if !(1..=10_000).contains(&number) {
                return None;
            }
            let slug = match place_obj.get("slug") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    if !is_slug(s) {
                        return None;
                    }
                    Some(s.clone())
                }
                _ => return None,
            };
            json!({ "kind": "slide", "number": number, "slug": slug })
        }
        "range" => {
            let sheet = place_obj.get("sheet")?.as_str()?;
            let range = place_obj.get("range")?.as_str()?;
            if !is_sheet_name(sheet) || !is_valid_sheet_range(range) {
                return None;
            }
            json!({ "kind": "range", "sheet": sheet, "range": range })
        }
        "node" => {
            let page = place_obj.get("page")?.as_str()?;
            let id = place_obj.get("id")?.as_str()?;
            if !is_diagram_id(page) || !is_diagram_id(id) {
                return None;
            }
            json!({ "kind": "node", "page": page, "id": id })
        }
        _ => return None,
    };

    let camera = match obj.get("camera") {
        None | Some(Value::Null) => Value::Null,
        Some(cam_val) => {
            let cam = cam_val.as_object()?;
            let x = cam.get("x")?.as_f64()?;
            let y = cam.get("y")?.as_f64()?;
            let z = cam.get("z")?.as_f64()?;
            let fitted = cam.get("fitted")?.as_bool()?;
            if !x.is_finite()
                || x.abs() > 10_000_000.0
                || !y.is_finite()
                || y.abs() > 10_000_000.0
                || !z.is_finite()
                || !(0.001..=100.0).contains(&z)
            {
                return None;
            }
            let width = cam
                .get("width")
                .and_then(Value::as_f64)
                .filter(|w| w.is_finite() && *w > 0.0 && *w <= 10_000_000.0);
            if kind == "page" {
                let mut cm = Map::new();
                cm.insert("x".into(), json!(x));
                cm.insert("y".into(), json!(y));
                cm.insert("z".into(), json!(z));
                cm.insert("fitted".into(), json!(fitted));
                if let Some(w) = width {
                    cm.insert("width".into(), json!(w));
                }
                Value::Object(cm)
            } else {
                Value::Null
            }
        }
    };

    Some(json!({ "place": clean_place, "camera": camera }))
}

fn validate_runtime_message(val: Option<&Value>) -> bool {
    let Some(obj) = val.and_then(Value::as_object) else {
        return false;
    };
    let Some(v) = obj.get("v").and_then(safe_i64) else {
        return false;
    };
    if v < 1 {
        return false;
    }
    let Some(id) = obj.get("id").and_then(Value::as_str) else {
        return false;
    };
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
    {
        return false;
    }
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return false;
    };
    if kind == "cancel" {
        return true;
    }
    let Some(cap) = obj.get("cap").and_then(Value::as_str) else {
        return false;
    };
    let cap_bytes = cap.as_bytes();
    if cap_bytes.is_empty()
        || cap_bytes.len() > 32
        || !cap_bytes[0].is_ascii_lowercase()
        || !cap_bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
    {
        return false;
    }
    if kind == "use" {
        return true;
    }
    if kind != "call" && kind != "stream" {
        return false;
    }
    let Some(op) = obj.get("op").and_then(Value::as_str) else {
        return false;
    };
    let op_bytes = op.as_bytes();
    !op_bytes.is_empty()
        && op_bytes.len() <= 32
        && op_bytes[0].is_ascii_lowercase()
        && op_bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn validate_export_format(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if !matches!(
        s,
        "docx" | "md" | "pptx" | "xlsx" | "csv" | "svg" | "mmd" | "html"
    ) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn validate_export_sheet(val: Option<&Value>, format: &str) -> Result<Option<i64>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    if format != "csv" && format != "svg" && format != "mmd" {
        return Err("invalid_request");
    }
    let n = safe_i64(v).ok_or("invalid_request")?;
    if !(0..=255).contains(&n) {
        return Err("invalid_request");
    }
    Ok(Some(n))
}

fn validate_legacy_page(val: Option<&Value>) -> Result<Option<(i64, i64)>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let obj = v.as_object().ok_or("invalid_request")?;
    let group = obj
        .get("group")
        .and_then(safe_i64)
        .ok_or("invalid_request")?;
    let index = obj
        .get("index")
        .and_then(safe_i64)
        .ok_or("invalid_request")?;
    if group < 0 || index < 1 {
        return Err("invalid_request");
    }
    Ok(Some((group, index)))
}

pub(crate) fn parse_request(
    data: &Value,
    projects: &[(String, String)],
) -> Result<ParsedRequest, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "list" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::List)
        }
        "hidden" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Hidden)
        }
        "read" => {
            check_allowed_keys(obj, &["action", "id", "version", "markSeen"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = match obj.get("version") {
                None => None,
                Some(v) => Some(parse_version_val(Some(v))?),
            };
            let mark_seen = match obj.get("markSeen") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            Ok(ParsedRequest::Read {
                id,
                version,
                mark_seen,
            })
        }
        "rename" => {
            check_allowed_keys(obj, &["action", "id", "title"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let raw_title = obj
                .get("title")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if has_control_chars(raw_title) {
                return Err("invalid_request");
            }
            let title = raw_title.trim();
            if title.is_empty() || longer_codepoints(title, ARTIFACT_TITLE_CHARS) {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::Rename {
                id,
                title: title.to_owned(),
            })
        }
        "trash" => {
            check_allowed_keys(obj, &["action", "id", "confirm"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            if let Some(v) = obj.get("confirm") {
                if !v.as_bool().ok_or("invalid_request")? {
                    return Err("invalid_request");
                }
            }
            Ok(ParsedRequest::Trash { id })
        }
        "erase" => {
            check_allowed_keys(obj, &["action", "id", "confirm"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            if obj.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::Erase { id })
        }
        "restore" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::Restore {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "restoreVersion" => {
            check_allowed_keys(obj, &["action", "id", "version", "baseVersion", "confirm"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let base_version = parse_version_val(obj.get("baseVersion"))?;
            if let Some(v) = obj.get("confirm") {
                if !v.as_bool().ok_or("invalid_request")? {
                    return Err("invalid_request");
                }
            }
            if version >= base_version {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::RestoreVersion {
                id,
                version,
                base_version,
            })
        }
        "watch" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::Watch {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "unwatch" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::Unwatch {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "view" => {
            check_allowed_keys(obj, &["action", "id", "page"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let page = match obj.get("page") {
                Some(Value::Null) => None,
                Some(Value::String(s)) if is_canvas_page_id(s) => Some(s.clone()),
                _ => return Err("invalid_request"),
            };
            Ok(ParsedRequest::View { id, page })
        }
        "position" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::Position {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "keepPosition" => {
            check_allowed_keys(obj, &["action", "id", "position"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let position = obj
                .get("position")
                .and_then(parse_artifact_position)
                .ok_or("invalid_request")?;
            Ok(ParsedRequest::KeepPosition { id, position })
        }
        "comments" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::Comments {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "comment" => {
            check_allowed_keys(obj, &["action", "id", "body", "anchor"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let raw_body = obj
                .get("body")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if has_disallowed_multiline_chars(raw_body) {
                return Err("invalid_request");
            }
            let body = raw_body.trim();
            if body.is_empty() || longer_codepoints(body, COMMENT_CHARS) {
                return Err("invalid_request");
            }
            let anchor = parse_comment_anchor_input(obj.get("anchor"))?;
            Ok(ParsedRequest::Comment {
                id,
                body: body.to_owned(),
                anchor,
            })
        }
        "reply" => {
            check_allowed_keys(obj, &["action", "id", "threadId", "body"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let thread_id = parse_thread_id_val(obj.get("threadId"))?;
            let raw_body = obj
                .get("body")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if has_disallowed_multiline_chars(raw_body) {
                return Err("invalid_request");
            }
            let body = raw_body.trim();
            if body.is_empty() || longer_codepoints(body, COMMENT_CHARS) {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::Reply {
                id,
                thread_id,
                body: body.to_owned(),
            })
        }
        "resolve" => {
            check_allowed_keys(obj, &["action", "id", "threadId", "resolved"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let thread_id = parse_thread_id_val(obj.get("threadId"))?;
            let resolved = obj
                .get("resolved")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            Ok(ParsedRequest::Resolve {
                id,
                thread_id,
                resolved,
            })
        }
        "deleteComment" => {
            check_allowed_keys(obj, &["action", "id", "threadId"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let thread_id = parse_thread_id_val(obj.get("threadId"))?;
            Ok(ParsedRequest::DeleteComment { id, thread_id })
        }
        "deleteCommentMessage" => {
            check_allowed_keys(obj, &["action", "id", "threadId", "commentN"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let thread_id = parse_thread_id_val(obj.get("threadId"))?;
            let comment_n = obj
                .get("commentN")
                .and_then(safe_i64)
                .ok_or("invalid_request")?;
            if !(0..=100_000).contains(&comment_n) {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::DeleteCommentMessage {
                id,
                thread_id,
                comment_n,
            })
        }
        "repin" => {
            check_allowed_keys(obj, &["action", "id", "threadId", "anchor"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let thread_id = parse_thread_id_val(obj.get("threadId"))?;
            let anchor = parse_comment_anchor_input(obj.get("anchor"))?.ok_or("invalid_request")?;
            Ok(ParsedRequest::Repin {
                id,
                thread_id,
                anchor,
            })
        }
        "markSent" => {
            check_allowed_keys(
                obj,
                &["action", "id", "threadIds", "sessionId", "sentComments"],
            )?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let raw_ids = obj
                .get("threadIds")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if raw_ids.is_empty() || raw_ids.len() > MAX_SENT_THREADS {
                return Err("invalid_request");
            }
            let mut thread_ids = Vec::with_capacity(raw_ids.len());
            let mut allowed_ids = HashSet::with_capacity(raw_ids.len());
            for entry in raw_ids {
                let tid = parse_thread_id_val(Some(entry))?;
                allowed_ids.insert(tid.clone());
                thread_ids.push(tid);
            }
            let raw_session = obj
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if raw_session.trim().is_empty()
                || utf16_len(raw_session) > 256
                || has_control_chars(raw_session)
            {
                return Err("invalid_request");
            }
            let sent_comments = parse_sent_comments_input(obj.get("sentComments"), &allowed_ids)?;
            Ok(ParsedRequest::MarkSent {
                id,
                thread_ids,
                session_id: raw_session.trim().to_owned(),
                sent_comments,
            })
        }
        "saveToProject" => {
            check_allowed_keys(
                obj,
                &[
                    "action",
                    "id",
                    "version",
                    "path",
                    "sync",
                    "replace",
                    "confirmReplace",
                ],
            )?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let raw_path = obj
                .get("path")
                .and_then(Value::as_str)
                .ok_or("invalid_path")?;
            if has_control_chars(raw_path) {
                return Err("invalid_path");
            }
            let trimmed = raw_path.trim();
            if project_file_problem(trimmed, &["md"]).is_some() {
                return Err("invalid_path");
            }
            let sync = match obj.get("sync") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            let replace = match obj.get("replace") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            let confirm_replace = match obj.get("confirmReplace") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            if confirm_replace == Some(false) && replace {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::SaveToProject {
                id,
                version,
                path: normalize_project_file(trimmed),
                sync,
                replace,
            })
        }
        "stopSync" => {
            check_allowed_keys(obj, &["action", "id", "version", "projectFile", "confirm"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = match obj.get("version") {
                None => None,
                Some(v) => Some(parse_version_val(Some(v))?),
            };
            let project_file = match obj.get("projectFile") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_path")?;
                    if has_control_chars(s) {
                        return Err("invalid_path");
                    }
                    let trimmed = s.trim();
                    if project_file_problem(trimmed, &["md"]).is_some() {
                        return Err("invalid_path");
                    }
                    Some(normalize_project_file(trimmed))
                }
            };
            if let Some(v) = obj.get("confirm") {
                if !v.as_bool().ok_or("invalid_request")? {
                    return Err("invalid_request");
                }
            }
            Ok(ParsedRequest::StopSync {
                id,
                version,
                project_file,
            })
        }
        "officeSummary" => {
            check_allowed_keys(obj, &["action", "projectPath", "path"])?;
            let raw_project = obj
                .get("projectPath")
                .and_then(Value::as_str)
                .ok_or("invalid_path")?;
            if raw_project.is_empty()
                || utf16_len(raw_project) > MAX_PROJECT_CHARS
                || has_control_chars(raw_project)
            {
                return Err("invalid_path");
            }
            let path = parse_office_file_path(obj.get("path"))?;
            Ok(ParsedRequest::OfficeSummary {
                project_path: raw_project.to_owned(),
                path,
            })
        }
        "openOfficeFile" => {
            check_allowed_keys(obj, &["action", "projectPath", "path", "sync"])?;
            let raw_project = obj
                .get("projectPath")
                .and_then(Value::as_str)
                .ok_or("invalid_path")?;
            if raw_project.is_empty()
                || utf16_len(raw_project) > MAX_PROJECT_CHARS
                || has_control_chars(raw_project)
            {
                return Err("invalid_path");
            }
            let path = parse_office_file_path(obj.get("path"))?;
            let sync = obj
                .get("sync")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            Ok(ParsedRequest::OpenOfficeFile {
                project_path: raw_project.to_owned(),
                path,
                sync,
            })
        }
        "saveBack" => {
            check_allowed_keys(obj, &["action", "id", "version", "sync", "ask", "replace"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let sync = match obj.get("sync") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            let ask = match obj.get("ask") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            let replace = match obj.get("replace") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            Ok(ParsedRequest::SaveBack {
                id,
                version,
                sync,
                ask,
                replace,
            })
        }
        "inspectHtml" => {
            check_allowed_keys(obj, &["action", "id", "version", "path"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let path = parse_safe_html_path(obj.get("path"))?;
            Ok(ParsedRequest::InspectHtml { id, version, path })
        }
        "setParams" => {
            check_allowed_keys(obj, &["action", "id", "baseVersion", "path", "values"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let base_version = parse_version_val(obj.get("baseVersion"))?;
            let path = parse_safe_html_path(obj.get("path"))?;
            let values = parse_set_params_values(obj.get("values"))?;
            Ok(ParsedRequest::SetParams {
                id,
                base_version,
                path,
                values,
            })
        }
        "editElement" => {
            check_allowed_keys(
                obj,
                &[
                    "action",
                    "id",
                    "baseVersion",
                    "path",
                    "offset",
                    "style",
                    "text",
                ],
            )?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let base_version = parse_version_val(obj.get("baseVersion"))?;
            let path = parse_safe_html_path(obj.get("path"))?;
            let offset = obj
                .get("offset")
                .and_then(safe_i64)
                .ok_or("invalid_request")?;
            if !(0..=MAX_OFFSET).contains(&offset) {
                return Err("invalid_request");
            }
            let (style, text) = parse_edit_element_change(obj.get("style"), obj.get("text"))?;
            Ok(ParsedRequest::EditElement {
                id,
                base_version,
                path,
                offset,
                style,
                text,
            })
        }
        "canvasOps" => {
            check_allowed_keys(obj, &["action", "id", "ops", "client", "clientSeq"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let ops = obj
                .get("ops")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if ops.is_empty() {
                return Err("invalid_request");
            }
            if ops.len() > CANVAS_LIMITS_OPS {
                return Err("text_too_long");
            }
            let client = obj
                .get("client")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if client.is_empty() || utf16_len(client) > MAX_ID_CHARS || has_control_chars(client) {
                return Err("invalid_request");
            }
            let client_seq = obj
                .get("clientSeq")
                .and_then(safe_i64)
                .ok_or("invalid_request")?;
            if client_seq < 0 {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::CanvasOps {
                id,
                ops: ops.clone(),
                client: client.to_owned(),
                client_seq,
            })
        }
        "canvasConvert" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::CanvasConvert {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "runtime" => {
            check_allowed_keys(obj, &["action", "artifactId", "message", "stream"])?;
            let artifact_id = parse_artifact_id_val(obj.get("artifactId"))?;
            let message = obj.get("message").ok_or("invalid_request")?;
            if !validate_runtime_message(Some(message)) {
                return Err("invalid_request");
            }
            let stream = match obj.get("stream") {
                None => None,
                Some(raw_stream) => {
                    let s = raw_stream.as_str().ok_or("invalid_request")?;
                    if s.is_empty() || utf16_len(s) > MAX_ID_CHARS || has_control_chars(s) {
                        return Err("invalid_request");
                    }
                    Some(s.to_owned())
                }
            };
            Ok(ParsedRequest::Runtime {
                artifact_id,
                message: message.clone(),
                stream,
            })
        }
        "writeContent" => {
            check_allowed_keys(obj, &["action", "id", "baseVersion", "text"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let base_version = parse_version_val(obj.get("baseVersion"))?;
            let text = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if utf16_len(text) > MAX_WRITE_TEXT_CHARS || has_disallowed_multiline_chars(text) {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::WriteContent {
                id,
                base_version,
                text: text.to_owned(),
            })
        }
        "consent" => {
            check_allowed_keys(obj, &["action", "requestId", "allow"])?;
            let req_id = obj
                .get("requestId")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if req_id.is_empty() || utf16_len(req_id) > MAX_ID_CHARS || has_control_chars(req_id) {
                return Err("invalid_request");
            }
            let allow = obj
                .get("allow")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            Ok(ParsedRequest::Consent {
                request_id: req_id.to_owned(),
                allow,
            })
        }
        "consents" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Consents)
        }
        "revokeConsent" => {
            check_allowed_keys(obj, &["action", "id"])?;
            Ok(ParsedRequest::RevokeConsent {
                id: parse_artifact_id_val(obj.get("id"))?,
            })
        }
        "export" => {
            check_allowed_keys(obj, &["action", "id", "version", "format", "sheet"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let format = validate_export_format(obj.get("format"))?;
            let sheet = validate_export_sheet(obj.get("sheet"), &format)?;
            Ok(ParsedRequest::Export {
                id,
                version,
                format,
                sheet,
            })
        }
        "image" => {
            check_allowed_keys(obj, &["action", "id", "version", "path"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let path = parse_safe_image_path(obj.get("path"))?;
            Ok(ParsedRequest::Image { id, version, path })
        }
        "openFrame" => {
            check_allowed_keys(
                obj,
                &[
                    "action",
                    "id",
                    "inline",
                    "preferStatic",
                    "version",
                    "path",
                    "theme",
                    "locale",
                    "legacyPage",
                ],
            )?;
            let inline = match obj.get("inline") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            let prefer_static = match obj.get("preferStatic") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = match obj.get("version") {
                None => None,
                Some(v) => Some(parse_version_val(Some(v))?),
            };
            let path = match obj.get("path") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_path")?;
                    if artifact_path_problem(s).is_some() {
                        return Err("invalid_path");
                    }
                    Some(s.to_owned())
                }
            };
            let theme = match obj.get("theme").and_then(Value::as_str) {
                Some(t @ ("light" | "dark")) => t.to_owned(),
                _ => return Err("invalid_request"),
            };
            let locale = match obj.get("locale").and_then(Value::as_str) {
                Some(l @ ("zh" | "en")) => l.to_owned(),
                _ => return Err("invalid_request"),
            };
            let legacy_page = validate_legacy_page(obj.get("legacyPage"))?;
            Ok(ParsedRequest::OpenFrame {
                id,
                inline,
                prefer_static,
                version,
                path,
                theme,
                locale,
                legacy_page,
            })
        }
        "readFile" => {
            check_allowed_keys(obj, &["action", "id", "version", "path"])?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let version = parse_version_val(obj.get("version"))?;
            let path = obj
                .get("path")
                .and_then(Value::as_str)
                .ok_or("invalid_path")?;
            if artifact_path_problem(path).is_some() {
                return Err("invalid_path");
            }
            Ok(ParsedRequest::ReadFile {
                id,
                version,
                path: path.to_owned(),
            })
        }
        "import" => {
            check_allowed_keys(obj, &["action", "path", "project"])?;
            let raw_path = obj
                .get("path")
                .and_then(Value::as_str)
                .ok_or("invalid_path")?;
            let trimmed = raw_path.trim();
            if trimmed.is_empty() || utf16_len(raw_path) > 4_096 || has_control_chars(raw_path) {
                return Err("invalid_path");
            }
            let b = trimmed.as_bytes();
            let is_abs = trimmed.starts_with('/')
                || (b.len() >= 3
                    && b[0].is_ascii_alphabetic()
                    && b[1] == b':'
                    && (b[2] == b'\\' || b[2] == b'/'))
                || trimmed.starts_with("\\\\");
            if !is_abs || trimmed.split(['/', '\\']).any(|seg| seg == "..") {
                return Err("invalid_path");
            }
            let project = match obj.get("project") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_request")?;
                    if s.trim().is_empty()
                        || utf16_len(s) > MAX_PROJECT_CHARS
                        || has_control_chars(s)
                    {
                        return Err("invalid_request");
                    }
                    if !projects.iter().any(|(p, _)| p == s) {
                        return Err("project_unavailable");
                    }
                    Some(s.to_owned())
                }
            };
            Ok(ParsedRequest::Import {
                path: trimmed.to_owned(),
                project,
            })
        }
        "prepareCapture" => {
            check_allowed_keys(
                obj,
                &[
                    "action",
                    "id",
                    "thread",
                    "version",
                    "path",
                    "theme",
                    "locale",
                    "width",
                    "height",
                    "legacyPage",
                ],
            )?;
            let id = parse_artifact_id_val(obj.get("id"))?;
            let thread = match obj.get("thread") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            let version = match obj.get("version") {
                None => None,
                Some(v) => Some(parse_version_val(Some(v))?),
            };
            let path = match obj.get("path") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_path")?;
                    if artifact_path_problem(s).is_some() {
                        return Err("invalid_path");
                    }
                    Some(s.to_owned())
                }
            };
            let theme = match obj.get("theme").and_then(Value::as_str) {
                Some(t @ ("light" | "dark")) => t.to_owned(),
                _ => return Err("invalid_request"),
            };
            let locale = match obj.get("locale").and_then(Value::as_str) {
                Some(l @ ("zh" | "en")) => l.to_owned(),
                _ => return Err("invalid_request"),
            };
            let mut dims = [None, None];
            for (idx, (key, max_dim)) in
                [("width", CAPTURE_MAX_WIDTH), ("height", CAPTURE_MAX_HEIGHT)]
                    .into_iter()
                    .enumerate()
            {
                if let Some(v) = obj.get(key)
                    && !v.is_null()
                {
                    let n = v.as_f64().ok_or("invalid_request")?;
                    if !n.is_finite() || n < 1.0 {
                        return Err("invalid_request");
                    }
                    dims[idx] = Some((n.round() as i64).clamp(CAPTURE_MIN_DIM, max_dim));
                }
            }
            let legacy_page = validate_legacy_page(obj.get("legacyPage"))?;
            Ok(ParsedRequest::PrepareCapture {
                id,
                thread,
                version,
                path,
                theme,
                locale,
                width: dims[0],
                height: dims[1],
                legacy_page,
            })
        }
        _ => Err("unsupported_op"),
    }
}
