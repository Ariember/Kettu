use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::parse::ParamValue;
use super::types::*;

const RAW_TEXT_TAGS: &[&str] = &[
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

const SKIP_INSPECT_TAGS: &[&str] = &[
    "html", "head", "meta", "link", "title", "script", "style", "noscript", "template", "base",
    "br", "wbr", "source", "track", "col", "colgroup",
];

const TEXT_BLOCK_TAGS: &[&str] = &[
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "p",
    "li",
    "blockquote",
    "pre",
    "figcaption",
    "dt",
    "dd",
    "td",
    "th",
    "button",
    "label",
    "summary",
];

const PAGE_SCAN_BYTES: usize = 2 * 1024 * 1024;
const TEXT_WINDOW_UTF16: usize = 2_000;
const MAX_NATIVE_HTML_BYTES: usize = 512 * 1024;

const STATIC_TAGS: &[&str] = &[
    "html",
    "head",
    "body",
    "title",
    "meta",
    "style",
    "main",
    "article",
    "header",
    "footer",
    "section",
    "aside",
    "nav",
    "div",
    "span",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "p",
    "br",
    "wbr",
    "hr",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "blockquote",
    "pre",
    "code",
    "kbd",
    "samp",
    "var",
    "b",
    "i",
    "strong",
    "em",
    "small",
    "s",
    "u",
    "sub",
    "sup",
    "mark",
    "abbr",
    "time",
    "del",
    "ins",
    "q",
    "cite",
    "figure",
    "figcaption",
    "table",
    "caption",
    "colgroup",
    "col",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "img",
    "svg",
    "g",
    "path",
    "line",
    "circle",
    "ellipse",
    "rect",
    "polygon",
    "polyline",
    "text",
    "tspan",
    "desc",
];

const CONTROL_TAGS: &[&str] = &[
    "button", "input", "label", "select", "option", "optgroup", "textarea",
];

const BROWSER_ATTRIBUTES: &[&str] = &[
    "src",
    "srcset",
    "href",
    "xlink:href",
    "background",
    "usemap",
    "ismap",
    "contenteditable",
    "tabindex",
    "draggable",
    "popover",
    "http-equiv",
];

const BROWSER_APIS: &[&str] = &[
    "fetch",
    "XMLHttpRequest",
    "WebSocket",
    "EventSource",
    "WebTransport",
    "Worker",
    "SharedWorker",
    "import",
    "localStorage",
    "sessionStorage",
    "indexedDB",
    "caches",
    "navigator",
    "location",
    "history",
    "performance",
    "postMessage",
    "MessageChannel",
    "BroadcastChannel",
    "chrome",
    "parent",
    "opener",
    "frames",
    "self",
    "matchMedia",
    "getComputedStyle",
    "ResizeObserver",
    "MutationObserver",
    "IntersectionObserver",
    "alert",
    "prompt",
    "confirm",
    "console",
    "crypto",
    "URL",
    "URLSearchParams",
    "Blob",
    "Image",
    "Audio",
    "FileReader",
    "CustomEvent",
    "Event",
    "dispatchEvent",
    "attachShadow",
    "getContext",
    "toDataURL",
    "DOMParser",
    "innerHTML",
    "outerHTML",
    "innerText",
    "insertAdjacentHTML",
    "append",
    "prepend",
    "removeChild",
    "replaceChild",
    "scrollIntoView",
    "scrollTop",
    "scrollLeft",
    "clientWidth",
    "clientHeight",
    "offsetWidth",
    "offsetHeight",
    "React",
    "ReactDOM",
    "Vue",
    "angular",
    "jQuery",
    "eval",
    "Function",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HtmlPreviewMode {
    Static,
    Interactive,
    Browser,
}

fn is_html_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0c | b'\r')
}

#[derive(Debug, Clone)]
pub(crate) struct SourceAttribute {
    pub(crate) name: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) value: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct StartTag {
    pub(crate) start: usize,
    pub(crate) name: String,
    pub(crate) name_end: usize,
    pub(crate) end: usize,
    pub(crate) attributes: Vec<SourceAttribute>,
}

pub(crate) fn byte_offset_of_utf16(text: &str, utf16_target: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_target {
            return Some(byte_idx);
        }
        if units > utf16_target {
            return None;
        }
        units += ch.len_utf16();
    }
    if units == utf16_target {
        Some(text.len())
    } else {
        None
    }
}

pub(crate) fn utf16_offset_of_byte(text: &str, byte_target: usize) -> usize {
    text[..byte_target.min(text.len())].encode_utf16().count()
}

fn read_attributes(text: &str, from: usize) -> Option<(usize, Vec<SourceAttribute>)> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut attributes = Vec::new();
    let mut i = from;
    while i < n {
        let c = bytes[i];
        if c == b'>' {
            return Some((i + 1, attributes));
        }
        if is_html_space(c) || c == b'/' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < n {
            let d = bytes[i];
            if is_html_space(d) || d == b'/' || d == b'>' || d == b'=' {
                break;
            }
            i += 1;
        }
        let name = text[start..i].to_ascii_lowercase();
        let mut j = i;
        while j < n && is_html_space(bytes[j]) {
            j += 1;
        }
        if j >= n || bytes[j] != b'=' {
            attributes.push(SourceAttribute {
                name,
                start,
                end: i,
                value: None,
            });
            continue;
        }
        j += 1;
        while j < n && is_html_space(bytes[j]) {
            j += 1;
        }
        if j >= n {
            return None;
        }
        let quote = bytes[j];
        if quote == b'"' || quote == b'\'' {
            let rest = &text[j + 1..];
            let close_rel = rest.find(quote as char)?;
            let close = j + 1 + close_rel;
            attributes.push(SourceAttribute {
                name,
                start,
                end: close + 1,
                value: Some(text[j + 1..close].to_owned()),
            });
            i = close + 1;
        } else {
            let val_start = j;
            while j < n && !is_html_space(bytes[j]) && bytes[j] != b'>' {
                j += 1;
            }
            attributes.push(SourceAttribute {
                name,
                start,
                end: j,
                value: Some(text[val_start..j].to_owned()),
            });
            i = j;
        }
    }
    None
}

fn find_raw_text_close(html: &str, from: usize, tag_name: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let tag_bytes = tag_name.as_bytes();
    let mut i = from;
    while i + 2 + tag_bytes.len() < bytes.len() {
        let rel = html[i..].find("</")?;
        let pos = i + rel;
        let name_start = pos + 2;
        let name_end = name_start + tag_bytes.len();
        if name_end >= bytes.len() {
            return None;
        }
        if bytes[name_start..name_end].eq_ignore_ascii_case(tag_bytes) {
            let after = bytes[name_end];
            if is_html_space(after) || after == b'/' || after == b'>' {
                return Some(name_end);
            }
        }
        i = pos + 2;
    }
    None
}

pub(crate) fn each_start_tag<F>(html: &str, mut visit: F)
where
    F: FnMut(StartTag) -> bool,
{
    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        let Some(rel) = html[i..].find('<') else {
            return;
        };
        let lt = i + rel;
        if lt + 1 >= n {
            return;
        }
        let next = bytes[lt + 1];
        if html[lt..].starts_with("<!--") {
            let Some(end_rel) = html[lt + 4..].find("-->") else {
                return;
            };
            i = lt + 4 + end_rel + 3;
            continue;
        }
        if next == b'/' || next == b'!' || next == b'?' {
            let Some(end_rel) = html[lt + 2..].find('>') else {
                return;
            };
            i = lt + 2 + end_rel + 1;
            continue;
        }
        if !next.is_ascii_alphabetic() {
            i = lt + 1;
            continue;
        }
        let mut name_end = lt + 2;
        while name_end < n {
            let c = bytes[name_end];
            if is_html_space(c) || c == b'/' || c == b'>' {
                break;
            }
            name_end += 1;
        }
        let Some((end, attributes)) = read_attributes(html, name_end) else {
            return;
        };
        let name = html[lt + 1..name_end].to_ascii_lowercase();
        let is_plaintext = name == "plaintext";
        let is_raw = RAW_TEXT_TAGS.contains(&name.as_str());
        let tag_name_for_raw = if is_raw { Some(name.clone()) } else { None };
        let keep_going = visit(StartTag {
            start: lt,
            name,
            name_end,
            end,
            attributes,
        });
        if !keep_going {
            return;
        }
        i = end;
        if is_plaintext {
            return;
        }
        if let Some(raw_name) = tag_name_for_raw {
            let Some(close_end) = find_raw_text_close(html, end, &raw_name) else {
                return;
            };
            i = close_end;
        }
    }
}

pub(crate) fn start_tag_at(html: &str, byte_offset: usize) -> Option<StartTag> {
    if byte_offset >= html.len() || html.as_bytes()[byte_offset] != b'<' {
        return None;
    }
    let mut found = None;
    each_start_tag(html, |tag| {
        if tag.start < byte_offset {
            return true;
        }
        if tag.start == byte_offset {
            found = Some(tag);
        }
        false
    });
    found
}

pub(crate) fn text_content_range(html: &str, tag: &StartTag) -> Option<(usize, usize)> {
    if VOID_TAGS.contains(&tag.name.as_str())
        || RAW_TEXT_TAGS.contains(&tag.name.as_str())
        || tag.name == "template"
    {
        return None;
    }
    let rel = html[tag.end..].find('<')?;
    let lt = tag.end + rel;
    let close_prefix = format!("</{}", tag.name);
    let bytes = html.as_bytes();
    let close_end = lt + close_prefix.len();
    if close_end >= bytes.len() {
        return None;
    }
    if !bytes[lt..close_end].eq_ignore_ascii_case(close_prefix.as_bytes()) {
        return None;
    }
    let after = bytes[close_end];
    if !(is_html_space(after) || after == b'>' || after == b'/') {
        return None;
    }
    Some((tag.end, lt))
}

pub(crate) fn decode_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            out.push_str(&rest[amp..]);
            return out;
        };
        let body = &after[..semi];
        let decoded = if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X"))
        {
            if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .filter(|&c| c > 0 && c <= 0x10_ffff)
                    .and_then(char::from_u32)
            } else {
                None
            }
        } else if let Some(dec) = body.strip_prefix('#') {
            if !dec.is_empty() && dec.bytes().all(|b| b.is_ascii_digit()) {
                dec.parse::<u32>()
                    .ok()
                    .filter(|&c| c > 0 && c <= 0x10_ffff)
                    .and_then(char::from_u32)
            } else {
                None
            }
        } else if !body.is_empty() && body.bytes().all(|b| b.is_ascii_alphabetic()) {
            match body.to_ascii_lowercase().as_str() {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{00a0}'),
                _ => None,
            }
        } else {
            None
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn strip_tags_to_plain_text(fragment: &str, max_chars: usize) -> String {
    let mut without = String::with_capacity(fragment.len());
    let mut in_tag = false;
    for ch in fragment.chars() {
        if ch == '<' {
            in_tag = true;
            without.push(' ');
        } else if ch == '>' {
            in_tag = false;
            without.push(' ');
        } else if !in_tag {
            without.push(ch);
        }
    }
    let decoded = decode_text(&without);
    let collapsed = collapse_ws(&decoded);
    sanitize_line(&collapsed, max_chars)
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_ws && !out.is_empty() {
                out.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

pub(crate) fn plain_text_html(html: &str) -> String {
    let mut without = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        if ch == '<' {
            in_tag = true;
            without.push(' ');
        } else if ch == '>' {
            in_tag = false;
            without.push(' ');
        } else if !in_tag {
            without.push(ch);
        }
    }
    collapse_ws(&decode_text(&without))
}

pub(crate) fn count_pages(html: &str) -> i64 {
    let scanned = if html.len() <= PAGE_SCAN_BYTES {
        html
    } else {
        let mut end = PAGE_SCAN_BYTES;
        while end > 0 && !html.is_char_boundary(end) {
            end -= 1;
        }
        &html[..end]
    };
    let mut count = 0i64;
    each_start_tag(scanned, |tag| {
        if tag.attributes.iter().any(|a| a.name == "data-page") {
            count += 1;
        }
        true
    });
    count
}

pub(crate) fn find_html_anchor(
    html: &str,
    old_utf16_offset: i64,
    tag_name: &str,
    anchor_text: &str,
    page: Option<i64>,
) -> Option<i64> {
    let needle = plain_text_html(anchor_text);
    if needle.is_empty() {
        return None;
    }
    let mut page_starts_u16 = Vec::new();
    let mut last_b = 0usize;
    let mut cur_u16 = 0usize;
    each_start_tag(html, |tag| {
        cur_u16 += html[last_b..tag.start].encode_utf16().count();
        last_b = tag.start;
        if tag.attributes.iter().any(|a| a.name == "data-page") {
            page_starts_u16.push(cur_u16 as i64);
        }
        true
    });

    let page_of = |off: i64| -> i64 {
        let mut low = 0usize;
        let mut high = page_starts_u16.len();
        while low < high {
            let mid = (low + high) >> 1;
            if page_starts_u16[mid] <= off {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low as i64
    };

    let mut best: Option<(i64, bool, i64)> = None;
    let mut last_b2 = 0usize;
    let mut cur_u16_2 = 0usize;
    each_start_tag(html, |tag| {
        cur_u16_2 += html[last_b2..tag.start].encode_utf16().count();
        last_b2 = tag.start;
        if tag.name != tag_name {
            return true;
        }
        let window_slice = slice_utf16(&html[tag.end..], TEXT_WINDOW_UTF16);
        let text = plain_text_html(window_slice);
        if !text.starts_with(&needle) {
            return true;
        }
        let off = cur_u16_2 as i64;
        let same_page = page.is_some_and(|p| page_of(off) == p);
        let dist = (off - old_utf16_offset).abs();
        let better = match best {
            None => true,
            Some((_, best_same, best_dist)) => {
                (same_page && !best_same) || (same_page == best_same && dist < best_dist)
            }
        };
        if better {
            best = Some((off, same_page, dist));
        }
        true
    });
    best.map(|(off, _, _)| off)
}

fn is_param_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'#') {
        return false;
    }
    let rest = &bytes[1..];
    matches!(rest.len(), 3 | 4 | 6 | 8) && rest.iter().all(u8::is_ascii_hexdigit)
}

fn is_param_unit(s: &str) -> bool {
    s.len() <= 8 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'%')
}

#[derive(Debug, Clone)]
pub(crate) enum DeclaredParamKind {
    Color {
        value: String,
    },
    Text {
        value: String,
    },
    Number {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        unit: String,
    },
    Boolean {
        value: bool,
    },
    Choice {
        value: String,
        options: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct PageParam {
    pub(crate) name: String,
    pub(crate) label: String,
    pub(crate) kind: DeclaredParamKind,
}

impl PageParam {
    pub(crate) fn to_wire(&self) -> Value {
        match &self.kind {
            DeclaredParamKind::Color { value } => json!({
                "name": self.name,
                "label": self.label,
                "type": "color",
                "value": value,
            }),
            DeclaredParamKind::Text { value } => json!({
                "name": self.name,
                "label": self.label,
                "type": "text",
                "value": value,
            }),
            DeclaredParamKind::Number {
                value,
                min,
                max,
                step,
                unit,
            } => json!({
                "name": self.name,
                "label": self.label,
                "type": "number",
                "value": value,
                "min": min,
                "max": max,
                "step": step,
                "unit": unit,
            }),
            DeclaredParamKind::Boolean { value } => json!({
                "name": self.name,
                "label": self.label,
                "type": "boolean",
                "value": value,
            }),
            DeclaredParamKind::Choice { value, options } => json!({
                "name": self.name,
                "label": self.label,
                "type": "choice",
                "value": value,
                "options": options,
            }),
        }
    }

    pub(crate) fn accepts(&self, val: &ParamValue) -> bool {
        match (&self.kind, val) {
            (DeclaredParamKind::Color { .. }, ParamValue::String(s)) => is_param_color(s),
            (DeclaredParamKind::Text { .. }, ParamValue::String(s)) => utf16_len(s) <= 200,
            (DeclaredParamKind::Number { min, max, .. }, ParamValue::Number(n)) => {
                n.is_finite() && *n >= *min && *n <= *max
            }
            (DeclaredParamKind::Boolean { .. }, ParamValue::Bool(_)) => true,
            (DeclaredParamKind::Choice { options, .. }, ParamValue::String(s)) => {
                options.contains(s)
            }
            _ => false,
        }
    }
}

pub(crate) fn params_range(html: &str) -> Option<(usize, usize)> {
    let open_re = regex::Regex::new(r"(?i)<script\b[^>]*\bdata-kettu-params\b[^>]*>").ok()?;
    let m = open_re.find(html)?;
    let start = m.end();
    let close_re = regex::Regex::new(r"(?i)</script\s*>").ok()?;
    let close = close_re.find(&html[start..])?;
    Some((start, start + close.start()))
}

pub(crate) fn parse_params(json_text: &str) -> Vec<PageParam> {
    let Ok(Value::Object(raw)) = serde_json::from_str::<Value>(json_text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, val) in raw {
        if out.len() >= PARAMS_MAX {
            break;
        }
        if !is_param_name(&name) {
            continue;
        }
        let Some(obj) = val.as_object() else {
            continue;
        };
        let label = obj
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| slice_utf16(s, 60).to_owned())
            .unwrap_or_else(|| name.clone());
        let kind = match obj.get("type").and_then(Value::as_str) {
            Some("color") => {
                let Some(v) = obj.get("value").and_then(Value::as_str) else {
                    continue;
                };
                if !is_param_color(v) {
                    continue;
                }
                DeclaredParamKind::Color {
                    value: v.to_owned(),
                }
            }
            Some("text") => {
                let Some(v) = obj.get("value").and_then(Value::as_str) else {
                    continue;
                };
                DeclaredParamKind::Text {
                    value: slice_utf16(v, 200).to_owned(),
                }
            }
            Some("number") => {
                let Some(v) = obj
                    .get("value")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                else {
                    continue;
                };
                let min = obj
                    .get("min")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .unwrap_or(0.0);
                let max = obj
                    .get("max")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .unwrap_or(100.0)
                    .max(min);
                let step = obj
                    .get("step")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .unwrap_or(1.0)
                    .max(0.001);
                let unit = obj
                    .get("unit")
                    .and_then(Value::as_str)
                    .filter(|u| is_param_unit(u))
                    .unwrap_or("")
                    .to_owned();
                DeclaredParamKind::Number {
                    value: v.clamp(min, max),
                    min,
                    max,
                    step,
                    unit,
                }
            }
            Some("boolean") => {
                let Some(v) = obj.get("value").and_then(Value::as_bool) else {
                    continue;
                };
                DeclaredParamKind::Boolean { value: v }
            }
            Some("choice") => {
                let options: Vec<String> = obj
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(|s| slice_utf16(s, 60).to_owned())
                            .take(20)
                            .collect()
                    })
                    .unwrap_or_default();
                let Some(v) = obj.get("value").and_then(Value::as_str) else {
                    continue;
                };
                if !options.iter().any(|o| o == v) {
                    continue;
                }
                DeclaredParamKind::Choice {
                    value: v.to_owned(),
                    options,
                }
            }
            _ => continue,
        };
        out.push(PageParam { name, label, kind });
    }
    out
}

pub(crate) fn with_param_values(
    html: &str,
    values: &BTreeMap<String, ParamValue>,
) -> Result<String, &'static str> {
    let Some((start, end)) = params_range(html) else {
        return Err("invalid_request");
    };
    let slice = &html[start..end];
    let mut raw: Map<String, Value> = serde_json::from_str::<Value>(slice)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .ok_or("invalid_request")?;
    let declared: HashMap<String, PageParam> = parse_params(slice)
        .into_iter()
        .map(|p| (p.name.clone(), p))
        .collect();
    for (name, val) in values {
        let Some(param) = declared.get(name) else {
            return Err("invalid_request");
        };
        if !param.accepts(val) {
            return Err("invalid_request");
        }
        let json_val = match val {
            ParamValue::Bool(b) => Value::Bool(*b),
            ParamValue::Number(n) => json!(*n),
            ParamValue::String(s) => Value::String(s.clone()),
        };
        let entry = raw.get_mut(name).and_then(Value::as_object_mut);
        if let Some(obj) = entry {
            obj.insert("value".into(), json_val);
        } else {
            let mut obj = Map::new();
            obj.insert("value".into(), json_val);
            raw.insert(name.clone(), Value::Object(obj));
        }
    }
    let formatted = serde_json::to_string_pretty(&Value::Object(raw))
        .map_err(|_| "request_failed")?
        .replace("</", "<\\/");
    Ok(format!(
        "{}\n{}\n{}",
        &html[..start],
        formatted,
        &html[end..]
    ))
}

fn split_declarations(style: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut from = 0usize;
    for (idx, ch) in style.char_indices() {
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
        } else if ch == ';' && depth == 0 {
            let part = style[from..idx].trim();
            if !part.is_empty() {
                out.push(part.to_owned());
            }
            from = idx + 1;
        }
    }
    let tail = style[from..].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    out
}

fn style_with(existing: &str, style: &BTreeMap<String, String>) -> String {
    let mut parts: Vec<String> = split_declarations(existing)
        .into_iter()
        .filter(|decl| {
            let Some(colon) = decl.find(':') else {
                return true;
            };
            let prop = decl[..colon].trim().to_ascii_lowercase();
            !style.contains_key(&prop)
        })
        .collect();
    for (prop, val) in style {
        parts.push(format!("{prop}: {val}"));
    }
    parts.join("; ")
}

fn escape_attr(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;")
}

fn escape_html_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn edit_element(
    html: &str,
    utf16_offset: i64,
    style: Option<&BTreeMap<String, String>>,
    text: Option<&str>,
) -> Result<String, &'static str> {
    if utf16_offset < 0 {
        return Err("invalid_request");
    }
    let byte_offset = byte_offset_of_utf16(html, utf16_offset as usize).ok_or("invalid_request")?;
    let tag = start_tag_at(html, byte_offset).ok_or("invalid_request")?;
    let mut out = html.to_owned();
    if let Some(new_text) = text {
        if utf16_len(new_text) > EDIT_TEXT_CHARS {
            return Err("invalid_request");
        }
        let (start, end) = text_content_range(html, &tag).ok_or("invalid_request")?;
        out = format!(
            "{}{}{}",
            &out[..start],
            escape_html_text(new_text),
            &out[end..]
        );
    }
    if let Some(new_style) = style
        && !new_style.is_empty()
    {
        let current = tag.attributes.iter().find(|a| a.name == "style");
        let existing_val = current
            .and_then(|a| a.value.as_deref())
            .map(decode_text)
            .unwrap_or_default();
        let merged = style_with(&existing_val, new_style);
        let attr = format!("style=\"{}\"", escape_attr(&merged));
        if let Some(cur) = current {
            out = format!("{}{}{}", &out[..cur.start], attr, &out[cur.end..]);
        } else {
            out = format!("{} {}{}", &out[..tag.name_end], attr, &out[tag.name_end..]);
        }
    }
    Ok(out)
}

fn parse_inline_editable_style(raw: Option<&str>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(style_str) = raw else {
        return out;
    };
    for decl in style_str.split(';') {
        let Some(colon) = decl.find(':') else {
            continue;
        };
        if colon == 0 {
            continue;
        }
        let prop = decl[..colon].trim().to_ascii_lowercase();
        if !EDITABLE_PROPERTIES.contains(&prop.as_str()) {
            continue;
        }
        let value = decl[colon + 1..].trim();
        if value.is_empty() || utf16_len(value) > 80 || has_control_chars(value) {
            continue;
        }
        out.insert(prop, Value::String(value.to_owned()));
    }
    out
}

pub(crate) fn inspect_html_source(path: &str, version: i64, html: &str) -> Value {
    let html_u16_len = utf16_len(html);
    if html.is_empty() || html_u16_len > MAX_HTML_INSPECT_CHARS {
        return json!({
            "path": path,
            "version": version,
            "pageTitle": Value::Null,
            "headings": [],
            "textBlocks": [],
            "params": [],
            "elements": [],
            "elementsTruncated": html_u16_len > MAX_HTML_INSPECT_CHARS,
        });
    }

    let params: Vec<Value> = params_range(html)
        .map(|(s, e)| {
            parse_params(&html[s..e])
                .into_iter()
                .map(|p| p.to_wire())
                .collect()
        })
        .unwrap_or_default();

    let comment_re = regex::Regex::new(r"<!--[\s\S]*?-->").unwrap();
    let no_comments = comment_re.replace_all(html, " ");
    let strip_re =
        regex::Regex::new(r"(?is)<(?:script|style|noscript|template)\b[^>]*>[\s\S]*?</(?:script|style|noscript|template)>")
            .unwrap();
    let safe_html = strip_re.replace_all(&no_comments, " ");

    let title_re = regex::Regex::new(r"(?is)<title\b[^>]*>([\s\S]*?)</title>").unwrap();
    let page_title = title_re
        .captures(&safe_html)
        .and_then(|c| c.get(1))
        .map(|m| strip_tags_to_plain_text(m.as_str(), 120))
        .filter(|s| !s.is_empty());

    let heading_re = regex::Regex::new(r"(?is)<h([1-3])\b[^>]*>([\s\S]*?)</h[1-3]>").unwrap();
    let mut headings: Vec<String> = Vec::new();
    let mut seen_headings: HashSet<String> = HashSet::new();
    for cap in heading_re.captures_iter(&safe_html) {
        if headings.len() >= MAX_HTML_HEADINGS {
            break;
        }
        if let Some(m) = cap.get(2) {
            let cleaned = strip_tags_to_plain_text(m.as_str(), 140);
            if !cleaned.is_empty() && seen_headings.insert(cleaned.clone()) {
                headings.push(cleaned);
            }
        }
    }

    let mut has_body = false;
    each_start_tag(html, |tag| {
        if tag.name == "body" {
            has_body = true;
            return false;
        }
        true
    });

    let mut in_body = false;
    let mut text_blocks: Vec<String> = Vec::new();
    let mut elements: Vec<Value> = Vec::new();
    let mut elements_truncated = false;
    let mut last_byte = 0usize;
    let mut utf16_pos = 0usize;

    each_start_tag(html, |tag| {
        utf16_pos += html[last_byte..tag.start].encode_utf16().count();
        last_byte = tag.start;

        if tag.name == "body" {
            in_body = true;
            return true;
        }
        if has_body && !in_body {
            return true;
        }
        if SKIP_INSPECT_TAGS.contains(&tag.name.as_str()) {
            return true;
        }

        let range = text_content_range(html, &tag);
        let text_only = range.is_some();
        let raw_text = range
            .map(|(s, e)| decode_text(&html[s..e]))
            .unwrap_or_default();
        let clean_text = sanitize_line(&collapse_ws(&raw_text), 240);
        let style_attr = tag
            .attributes
            .iter()
            .find(|a| a.name == "style")
            .and_then(|a| a.value.as_deref());
        let style = parse_inline_editable_style(style_attr);

        if text_only
            && !clean_text.is_empty()
            && TEXT_BLOCK_TAGS.contains(&tag.name.as_str())
            && text_blocks.len() < MAX_HTML_TEXT_BLOCKS
        {
            let is_h = tag.name.len() == 2
                && tag.name.starts_with('h')
                && matches!(tag.name.as_bytes()[1], b'1'..=b'6');
            if is_h {
                text_blocks.push(format!("{}: {clean_text}", tag.name.to_ascii_uppercase()));
            } else {
                text_blocks.push(clean_text.clone());
            }
        }

        let interesting = text_only
            || !style.is_empty()
            || matches!(
                tag.name.as_str(),
                "section"
                    | "header"
                    | "footer"
                    | "nav"
                    | "main"
                    | "article"
                    | "aside"
                    | "button"
                    | "a"
                    | "img"
                    | "div"
            );
        if !interesting {
            return true;
        }

        if elements.len() >= MAX_HTML_ELEMENTS {
            elements_truncated = true;
            return false;
        }
        elements.push(json!({
            "offset": utf16_pos as i64,
            "tag": tag.name,
            "text": clean_text,
            "textOnly": text_only,
            "style": Value::Object(style),
        }));
        true
    });

    json!({
        "path": path,
        "version": version,
        "pageTitle": page_title,
        "headings": headings,
        "textBlocks": text_blocks,
        "params": params,
        "elements": elements,
        "elementsTruncated": elements_truncated,
    })
}

fn blank_js_strings_and_comments(source: &str) -> String {
    let re = regex::Regex::new(
        r#"//[^\r\n]*|/\*[\s\S]*?(?:\*/|$)|"(?:[^"\\]|\\[\s\S])*"?|'(?:[^'\\]|\\[\s\S])*'?"#,
    )
    .unwrap();
    let mut out = String::with_capacity(source.len());
    let mut last = 0usize;
    for m in re.find_iter(source) {
        out.push_str(&source[last..m.start()]);
        for _ in 0..m.as_str().len() {
            out.push(' ');
        }
        last = m.end();
    }
    out.push_str(&source[last..]);
    out
}

fn supports_inline_script(source: &str) -> bool {
    let code = blank_js_strings_and_comments(source);
    let doc_re = regex::Regex::new(r"\bdocument\b").unwrap();
    let allowed_doc_re = regex::Regex::new(
        r"^\s*\??\.\s*(?:body|getElementById|querySelector(?:All)?|createElement|addEventListener|removeEventListener)\b",
    )
    .unwrap();
    for m in doc_re.find_iter(&code) {
        if !allowed_doc_re.is_match(&code[m.end()..]) {
            return false;
        }
    }
    let win_re = regex::Regex::new(r"\b(?:window|globalThis)\b").unwrap();
    let allowed_win_re = regex::Regex::new(
        r"^\s*\??\.\s*(?:document|(?:set|clear)(?:Timeout|Interval)|(?:request|cancel)AnimationFrame)\b",
    )
    .unwrap();
    for m in win_re.find_iter(&code) {
        if !allowed_win_re.is_match(&code[m.end()..]) {
            return false;
        }
    }
    let bad_prop_re = regex::Regex::new(r"\.\s*on[a-z]+\b|\bcapture\s*:\s*true\b").unwrap();
    if bad_prop_re.is_match(&code) {
        return false;
    }
    let ident_re = regex::Regex::new(r"[$A-Za-z0-9_]+").unwrap();
    for m in ident_re.find_iter(&code) {
        if BROWSER_APIS.contains(&m.as_str()) {
            return false;
        }
    }
    let call_re = regex::Regex::new(r"\b(addEventListener|createElement)\s*\(").unwrap();
    let event_re = regex::Regex::new(
        r#"^\s*['"](?:click|input|change|keydown|keyup|focus|blur|focusin|focusout)['"]\s*,"#,
    )
    .unwrap();
    let elem_re = regex::Regex::new(
        r#"(?i)^\s*['"](?:div|p|span|b|strong|em|i|code|pre|ul|ol|li|br|button|input|textarea|select|option|optgroup|label|section|article|h[123])['"]\s*\)"#,
    )
    .unwrap();
    for cap in call_re.captures_iter(&code) {
        let Some(whole) = cap.get(0) else {
            continue;
        };
        let Some(kind) = cap.get(1).map(|m| m.as_str()) else {
            continue;
        };
        let first = &source[whole.end()..];
        let ok = if kind == "addEventListener" {
            event_re.is_match(first)
        } else {
            elem_re.is_match(first)
        };
        if !ok {
            return false;
        }
    }
    true
}

fn supports_static_attributes(
    tag: &StartTag,
    browser_css: &regex::Regex,
    static_image: &regex::Regex,
    input_types: &regex::Regex,
    js_mime: &regex::Regex,
) -> bool {
    for attr in &tag.attributes {
        let name = attr.name.as_str();
        let value = attr.value.as_deref();
        if name == "src" && tag.name == "img" && value.is_some_and(|v| static_image.is_match(v)) {
            continue;
        }
        if name.starts_with("on")
            || name.starts_with("data-kettu-")
            || BROWSER_ATTRIBUTES.contains(&name)
        {
            return false;
        }
        if tag.name == "select" && name == "multiple" {
            return false;
        }
        if tag.name == "input"
            && name == "type"
            && let Some(v) = value
            && !input_types.is_match(v)
        {
            return false;
        }
        if tag.name == "script" {
            if name == "nomodule" || name == "language" {
                return false;
            }
            if name == "type"
                && let Some(v) = value
                && !v.trim().is_empty()
                && !js_mime.is_match(v.trim())
            {
                return false;
            }
        }
        if let Some(v) = value
            && (browser_css.is_match(v) || (name == "style" && v.contains('&')))
        {
            return false;
        }
    }
    true
}

/// Classifies whether a single-file web HTML artifact can render natively in GPUI (`Static` or
/// `Interactive`) or requires the full WebView browser shell (`Browser`), matching
/// `htmlPreviewMode` in `native/desktop/preview/live-artifact-html.ts`.
pub(crate) fn html_preview_mode(path: &str, html: &str) -> HtmlPreviewMode {
    if !is_html_path(path) || html.len() > MAX_NATIVE_HTML_BYTES {
        return HtmlPreviewMode::Browser;
    }
    let browser_css = regex::Regex::new(
        r"(?i)\\|@(?:import|font-face|(?:-webkit-)?keyframes)\b|(?:url|image|image-set|src|paint)\s*\(|:(?:focus|target)\b|\b(?:animation|transition)\b",
    )
    .unwrap();
    let pointer_css = regex::Regex::new(r"(?i):(?:hover|active)\b").unwrap();
    let static_image =
        regex::Regex::new(r"(?i)^data:image/(?:png|jpeg|webp);base64,[a-z0-9+/]+={0,2}$").unwrap();
    let input_types = regex::Regex::new(
        r"(?i)^(?:text|password|email|url|search|tel|number|checkbox|radio|hidden|button)$",
    )
    .unwrap();
    let js_mime = regex::Regex::new(r"(?i)^(?:text|application)/javascript$").unwrap();
    let close_script = regex::Regex::new(r"(?i)</script[\s/>]").unwrap();

    let mut supported = false;
    let mut has_script = false;
    let mut needs_interaction = false;
    let mut svg_depth = 0usize;

    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        let Some(rel) = html[i..].find('<') else {
            break;
        };
        let lt = i + rel;
        if lt + 1 >= n {
            break;
        }
        let next = bytes[lt + 1];
        if html[lt..].starts_with("<!--") {
            let Some(end_rel) = html[lt + 4..].find("-->") else {
                break;
            };
            i = lt + 4 + end_rel + 3;
            continue;
        }
        if next == b'/' {
            let Some(end_rel) = html[lt + 2..].find('>') else {
                break;
            };
            let close_name = html[lt + 2..lt + 2 + end_rel].trim().to_ascii_lowercase();
            if close_name == "svg" && svg_depth > 0 {
                svg_depth -= 1;
            }
            i = lt + 2 + end_rel + 1;
            continue;
        }
        if next == b'!' || next == b'?' {
            let Some(end_rel) = html[lt + 2..].find('>') else {
                break;
            };
            i = lt + 2 + end_rel + 1;
            continue;
        }
        if !next.is_ascii_alphabetic() {
            i = lt + 1;
            continue;
        }
        let mut name_end = lt + 2;
        while name_end < n {
            let c = bytes[name_end];
            if is_html_space(c) || c == b'/' || c == b'>' {
                break;
            }
            name_end += 1;
        }
        let Some((end, attributes)) = read_attributes(html, name_end) else {
            break;
        };
        let name = html[lt + 1..name_end].to_ascii_lowercase();
        let tag = StartTag {
            start: lt,
            name: name.clone(),
            name_end,
            end,
            attributes,
        };
        if tag.name == "svg" && end >= 2 && bytes[end - 2] != b'/' {
            svg_depth += 1;
        }
        supported =
            supports_static_attributes(&tag, &browser_css, &static_image, &input_types, &js_mime);
        if !supported {
            break;
        }
        if tag.name == "script" {
            let source = close_script
                .find(&html[tag.end..])
                .map(|m| &html[tag.end..tag.end + m.start()]);
            supported = svg_depth == 0 && source.is_some_and(supports_inline_script);
            if source.is_some_and(|s| !s.trim().is_empty()) {
                has_script = true;
            }
        } else if tag.name == "style" {
            let close_pos = html[tag.end..].find('<').map(|p| tag.end + p);
            supported = close_pos.is_some_and(|pos| {
                let css = &html[tag.end..pos];
                let ok_close = html
                    .get(pos..pos + 7)
                    .is_some_and(|s| s.eq_ignore_ascii_case("</style"));
                if ok_close && pointer_css.is_match(css) {
                    needs_interaction = true;
                }
                ok_close && !browser_css.is_match(css)
            });
        } else if CONTROL_TAGS.contains(&tag.name.as_str()) {
            needs_interaction = true;
        } else {
            supported = STATIC_TAGS.contains(&tag.name.as_str());
        }
        if tag.attributes.iter().any(|a| {
            a.name == "style" && a.value.as_deref().is_some_and(|v| pointer_css.is_match(v))
        }) {
            needs_interaction = true;
        }
        if !supported {
            break;
        }
        i = end;
        if name == "plaintext" {
            break;
        }
        if RAW_TEXT_TAGS.contains(&name.as_str()) {
            let Some(close_end) = find_raw_text_close(html, end, &name) else {
                break;
            };
            i = close_end;
        }
    }

    if !supported || (needs_interaction && !has_script) {
        HtmlPreviewMode::Browser
    } else if has_script {
        HtmlPreviewMode::Interactive
    } else {
        HtmlPreviewMode::Static
    }
}
