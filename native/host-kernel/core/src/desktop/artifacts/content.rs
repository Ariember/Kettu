use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::diagram::{MAX_EMBEDDED_DIAGRAMS, node_name, parse_diagram_ref};
use super::html::{inspect_html_source, utf16_offset_of_byte};
use super::parse::safe_i64;
use super::state::read_content_bytes;
use super::types::*;

const MAX_COORD: f64 = 1_000_000.0;
const MIN_PAGE_DIM: f64 = 1.0;
const MAX_PAGE_DIM: f64 = 20_000.0;
const MAX_DIFF_PAIRS: usize = 1_000_000;

#[derive(Debug, Clone)]
pub(crate) struct MdBlock {
    pub(crate) from_byte: usize,
    pub(crate) to_byte: usize,
    pub(crate) from_u16: usize,
    pub(crate) kind: &'static str,
}

fn is_thematic_break(trimmed: &str) -> bool {
    let bytes: Vec<u8> = trimmed
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t'))
        .collect();
    bytes.len() >= 3
        && matches!(bytes[0], b'-' | b'*' | b'_')
        && bytes.iter().all(|b| *b == bytes[0])
}

fn atx_heading_level(trimmed: &str) -> Option<usize> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        Some(hashes)
    } else {
        None
    }
}

fn fence_open(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_fence_close(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn is_bullet_item(trimmed: &str) -> bool {
    let b = trimmed.as_bytes();
    b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && matches!(b[1], b' ' | b'\t')
}

fn is_ordered_item(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 || digits + 1 >= trimmed.len() {
        return false;
    }
    let b = trimmed.as_bytes();
    matches!(b[digits], b'.' | b')') && matches!(b[digits + 1], b' ' | b'\t')
}

fn is_table_sep(trimmed: &str) -> bool {
    if !trimmed.contains('-') || !trimmed.contains('|') {
        return false;
    }
    trimmed
        .bytes()
        .all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t'))
}

fn is_link_reference(trimmed: &str) -> bool {
    if !trimmed.starts_with('[') {
        return false;
    }
    let Some(close) = trimmed.find("]:") else {
        return false;
    };
    close > 1 && !trimmed[close + 2..].trim().is_empty()
}

fn is_setext_underline(trimmed: &str) -> Option<usize> {
    let b = trimmed.as_bytes();
    if b.is_empty() {
        return None;
    }
    if b.iter().all(|&c| c == b'=') {
        Some(1)
    } else if b.iter().all(|&c| c == b'-') {
        Some(2)
    } else {
        None
    }
}

fn heading_kind(level: usize) -> &'static str {
    match level {
        1 => "ATXHeading1",
        2 => "ATXHeading2",
        3 => "ATXHeading3",
        4 => "ATXHeading4",
        5 => "ATXHeading5",
        _ => "ATXHeading6",
    }
}

/// Top-level Markdown block parser producing UTF-8 byte spans and UTF-16 start offsets.
pub(crate) fn markdown_blocks(text: &str) -> Vec<MdBlock> {
    let mut lines: Vec<(usize, usize, &str)> = Vec::new();
    let mut pos = 0usize;
    for raw in text.split('\n') {
        let len = raw.len();
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        lines.push((pos, pos + len, line));
        pos += len + 1;
    }

    let mut blocks = Vec::new();
    let mut i = 0usize;
    let n = lines.len();
    while i < n {
        let (start_b, end_b, line) = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if let Some((fch, flen)) = fence_open(trimmed) {
            let mut end = end_b;
            i += 1;
            while i < n {
                end = lines[i].1;
                if is_fence_close(lines[i].2.trim(), fch, flen) {
                    i += 1;
                    break;
                }
                i += 1;
            }
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: "FencedCode",
            });
            continue;
        }
        if let Some(level) = atx_heading_level(trimmed) {
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end_b,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: heading_kind(level),
            });
            i += 1;
            continue;
        }
        if is_thematic_break(trimmed) {
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end_b,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: "HorizontalRule",
            });
            i += 1;
            continue;
        }
        if line.starts_with("    ") || line.starts_with('\t') {
            let mut end = end_b;
            i += 1;
            while i < n {
                let l = lines[i].2;
                if l.starts_with("    ") || l.starts_with('\t') || l.trim().is_empty() {
                    if !l.trim().is_empty() {
                        end = lines[i].1;
                    }
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: "CodeBlock",
            });
            continue;
        }
        if trimmed.starts_with('>') {
            let mut end = end_b;
            i += 1;
            while i < n && !lines[i].2.trim().is_empty() {
                end = lines[i].1;
                i += 1;
            }
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: "Blockquote",
            });
            continue;
        }
        if is_bullet_item(trimmed) || is_ordered_item(trimmed) {
            let kind = if is_bullet_item(trimmed) {
                "BulletList"
            } else {
                "OrderedList"
            };
            let mut end = end_b;
            i += 1;
            while i < n {
                let l = lines[i].2;
                let lt = l.trim();
                if lt.is_empty() {
                    if i + 1 < n {
                        let next_t = lines[i + 1].2.trim();
                        let same_list = (kind == "BulletList" && is_bullet_item(next_t))
                            || (kind == "OrderedList" && is_ordered_item(next_t))
                            || lines[i + 1].2.starts_with("  ")
                            || lines[i + 1].2.starts_with('\t');
                        if same_list {
                            i += 1;
                            continue;
                        }
                    }
                    break;
                }
                if atx_heading_level(lt).is_some()
                    || fence_open(lt).is_some()
                    || is_thematic_break(lt)
                {
                    break;
                }
                end = lines[i].1;
                i += 1;
            }
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind,
            });
            continue;
        }
        if trimmed.contains('|') && i + 1 < n && is_table_sep(lines[i + 1].2.trim()) {
            let mut end = lines[i + 1].1;
            i += 2;
            while i < n && !lines[i].2.trim().is_empty() && lines[i].2.contains('|') {
                end = lines[i].1;
                i += 1;
            }
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: "Table",
            });
            continue;
        }
        if is_link_reference(trimmed) {
            blocks.push(MdBlock {
                from_byte: start_b,
                to_byte: end_b,
                from_u16: utf16_offset_of_byte(text, start_b),
                kind: "LinkReference",
            });
            i += 1;
            continue;
        }

        // Paragraph (or Setext heading).
        let mut end = end_b;
        let mut kind = "Paragraph";
        i += 1;
        while i < n {
            let lt = lines[i].2.trim();
            if lt.is_empty() {
                break;
            }
            if let Some(level) = is_setext_underline(lt) {
                end = lines[i].1;
                kind = if level == 1 {
                    "SetextHeading1"
                } else {
                    "SetextHeading2"
                };
                i += 1;
                break;
            }
            if atx_heading_level(lt).is_some()
                || fence_open(lt).is_some()
                || is_thematic_break(lt)
                || lt.starts_with('>')
                || is_bullet_item(lt)
                || is_ordered_item(lt)
            {
                break;
            }
            end = lines[i].1;
            i += 1;
        }
        blocks.push(MdBlock {
            from_byte: start_b,
            to_byte: end,
            from_u16: utf16_offset_of_byte(text, start_b),
            kind,
        });
    }
    blocks
}

pub(crate) fn block_tag(kind: &str) -> &'static str {
    match kind {
        "ATXHeading1" | "SetextHeading1" => "h1",
        "ATXHeading2" | "SetextHeading2" => "h2",
        "ATXHeading3" => "h3",
        "ATXHeading4" => "h4",
        "ATXHeading5" => "h5",
        "ATXHeading6" => "h6",
        "Paragraph" => "p",
        "BulletList" => "ul",
        "OrderedList" => "ol",
        "Table" => "table",
        "FencedCode" | "CodeBlock" => "pre",
        "Blockquote" => "blockquote",
        "HorizontalRule" => "hr",
        _ => "div",
    }
}

pub(crate) fn plain_words(source: &str) -> String {
    let mut lines = Vec::new();
    for line in source.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            lines.push(" ".to_owned());
            continue;
        }
        if is_setext_underline(t.trim()).is_some() || is_table_sep(t.trim()) {
            lines.push(" ".to_owned());
            continue;
        }
        let stripped = if let Some(lvl) = atx_heading_level(t) {
            t[lvl..].trim_start()
        } else if let Some(rest) = t.strip_prefix('>') {
            rest.strip_prefix(' ').unwrap_or(rest)
        } else if is_bullet_item(t) {
            let r = t[2..].trim_start();
            if r.starts_with("[ ] ") || r.starts_with("[x] ") || r.starts_with("[X] ") {
                r[4..].trim_start()
            } else {
                r
            }
        } else if is_ordered_item(t) {
            let digits = t.bytes().take_while(u8::is_ascii_digit).count();
            t[digits + 2..].trim_start()
        } else {
            line
        };
        lines.push(stripped.to_owned());
    }
    let joined = lines.join("\n");
    let link_re = regex::Regex::new(r"!?\[([^\]]*)\]\([^)]*\)").unwrap();
    let s1 = link_re.replace_all(&joined, "$1");
    let ref_re = regex::Regex::new(r"!?\[([^\]]*)\]\[[^\]]*\]").unwrap();
    let s2 = ref_re.replace_all(&s1, "$1");
    let s3 = s2.replace('|', " ");
    let mut out = String::with_capacity(s3.len());
    let chars: Vec<char> = s3.chars().collect();
    let mut idx = 0usize;
    while idx < chars.len() {
        let c = chars[idx];
        if c == '\\' && idx + 1 < chars.len() {
            out.push(chars[idx + 1]);
            idx += 2;
            continue;
        }
        if matches!(c, '*' | '~' | '`') {
            idx += 1;
            continue;
        }
        if c == '_' {
            let prev_alnum = idx > 0 && chars[idx - 1].is_alphanumeric();
            let next_alnum = idx + 1 < chars.len() && chars[idx + 1].is_alphanumeric();
            if !prev_alnum || !next_alnum {
                idx += 1;
                continue;
            }
        }
        out.push(c);
        idx += 1;
    }
    let mut collapsed = String::with_capacity(out.len());
    let mut in_ws = false;
    for ch in out.chars() {
        if ch.is_whitespace() {
            if !in_ws && !collapsed.is_empty() {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            collapsed.push(ch);
        }
    }
    collapsed.trim().to_owned()
}

pub(crate) fn extract_document_anchors(markdown: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for block in markdown_blocks(markdown) {
        if out.len() >= MAX_DOC_ANCHORS {
            break;
        }
        if block.kind == "LinkReference" {
            continue;
        }
        let tag = block_tag(block.kind);
        if !is_element_tag(tag) {
            continue;
        }
        let words = snippet(
            &plain_words(&markdown[block.from_byte..block.to_byte]),
            SNIPPET_CHARS,
        );
        let text = sanitize_line(&words, SNIPPET_CHARS);
        if text.is_empty() {
            continue;
        }
        out.push(json!({
            "offset": block.from_u16 as i64,
            "tag": tag,
            "text": text,
        }));
    }
    out
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let h1 = (bytes[i + 1] as char).to_digit(16)?;
            let h2 = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((h1 << 4) | h2) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn image_path_of(target: &str) -> Option<String> {
    let inner = target
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(target);
    if inner.starts_with('/') || inner.starts_with('#') {
        return None;
    }
    // Reject scheme: URIs (http:, https:, data:, kettu:, etc.).
    let scheme_len = inner
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        .count();
    if scheme_len > 0
        && inner.as_bytes()[0].is_ascii_alphabetic()
        && inner.as_bytes().get(scheme_len) == Some(&b':')
    {
        return None;
    }
    let before_q = inner.split(['?', '#']).next().unwrap_or("");
    let mut decoded = percent_decode(before_q)?;
    while let Some(rest) = decoded.strip_prefix("./") {
        decoded = rest.to_owned();
    }
    if decoded.is_empty() || decoded.split('/').any(|seg| seg == "..") {
        return None;
    }
    Some(decoded)
}

fn strip_code_from_markdown(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    for block in markdown_blocks(markdown) {
        if block.kind == "FencedCode" || block.kind == "CodeBlock" {
            continue;
        }
        out.push_str(&markdown[block.from_byte..block.to_byte]);
        out.push('\n');
    }
    // Strip inline code spans (`...`).
    let mut cleaned = String::with_capacity(out.len());
    let chars: Vec<char> = out.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '`' {
            let mut ticks = 0usize;
            while i + ticks < chars.len() && chars[i + ticks] == '`' {
                ticks += 1;
            }
            let mut j = i + ticks;
            let mut closed = None;
            while j + ticks <= chars.len() {
                if chars[j..j + ticks].iter().all(|&c| c == '`') {
                    closed = Some(j + ticks);
                    break;
                }
                j += 1;
            }
            if let Some(end) = closed {
                cleaned.push(' ');
                i = end;
                continue;
            }
        }
        cleaned.push(chars[i]);
        i += 1;
    }
    cleaned
}

fn extract_inline_image_targets(markdown: &str) -> Vec<String> {
    let non_code = strip_code_from_markdown(markdown);
    let re = regex::Regex::new(r"!\[[^\]]*\]\(([^)\r\n]+)\)").unwrap();
    let mut targets = Vec::new();
    for cap in re.captures_iter(&non_code) {
        if let Some(m) = cap.get(1) {
            let trimmed = m.as_str().trim_start();
            let target_len = if trimmed.starts_with('<') {
                trimmed.find('>').map(|i| i + 1).unwrap_or(trimmed.len())
            } else {
                trimmed.find(char::is_whitespace).unwrap_or(trimmed.len())
            };
            let target = &trimmed[..target_len];
            if !target.is_empty() {
                targets.push(target.to_owned());
            }
        }
    }
    targets
}

pub(crate) fn extract_document_images(markdown: &str, files: &[StoredFile]) -> Vec<String> {
    let mut available: Vec<&str> = Vec::new();
    let mut avail_set: HashSet<&str> = HashSet::new();
    for f in files {
        if is_image_path(&f.path) && avail_set.insert(f.path.as_str()) {
            available.push(f.path.as_str());
        }
    }
    if available.is_empty() {
        return Vec::new();
    }
    let mut ordered = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for target in extract_inline_image_targets(markdown) {
        if ordered.len() >= MAX_DOC_IMAGES {
            break;
        }
        if let Some(resolved) = image_path_of(&target)
            && avail_set.contains(resolved.as_str())
            && seen.insert(resolved.clone())
        {
            ordered.push(resolved);
        }
    }
    for path in available {
        if ordered.len() >= MAX_DOC_IMAGES {
            break;
        }
        if seen.insert(path.to_owned()) {
            ordered.push(path.to_owned());
        }
    }
    ordered
}

pub(crate) fn has_kettu_diagram_refs(markdown: &str) -> bool {
    let non_code = strip_code_from_markdown(markdown);
    non_code.to_ascii_lowercase().contains("kettu://")
}

fn normalize_md_label(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn unwrap_md_url(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() >= 2 {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn parse_link_ref_definitions(markdown: &str) -> HashMap<String, (usize, usize, String)> {
    let mut defs = HashMap::new();
    let mut block_code_ranges = Vec::new();
    for block in markdown_blocks(markdown) {
        if block.kind == "FencedCode" || block.kind == "CodeBlock" {
            block_code_ranges.push((block.from_byte, block.to_byte));
        }
    }
    let in_code = |pos: usize| block_code_ranges.iter().any(|&(s, e)| pos >= s && pos < e);
    let mut pos = 0usize;
    for raw_line in markdown.split('\n') {
        let line_len = raw_line.len();
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if !in_code(pos) {
            let lead = line.len() - line.trim_start().len();
            let trimmed = &line[lead..];
            if let Some(rest) = trimmed.strip_prefix('[')
                && let Some(close) = rest.find("]:")
                && close > 0
            {
                let key = normalize_md_label(&rest[..close]);
                let after_colon = &rest[close + 2..];
                let ws = after_colon.len() - after_colon.trim_start().len();
                let url_rest = &after_colon[ws..];
                let url_len = if url_rest.starts_with('<') {
                    url_rest.find('>').map(|i| i + 1).unwrap_or(url_rest.len())
                } else {
                    url_rest.find(char::is_whitespace).unwrap_or(url_rest.len())
                };
                if url_len > 0 && !defs.contains_key(&key) {
                    let url_start = pos + lead + 1 + close + 2 + ws;
                    let url_end = url_start + url_len;
                    defs.insert(key, (url_start, url_end, url_rest[..url_len].to_owned()));
                }
            }
        }
        pos += line_len + 1;
    }
    defs
}

fn extract_reference_image_targets(markdown: &str) -> Vec<(String, String)> {
    let defs = parse_link_ref_definitions(markdown);
    if defs.is_empty() {
        return Vec::new();
    }
    let non_code = strip_code_from_markdown(markdown);
    let mut found = Vec::new();
    let full_re = regex::Regex::new(r"!\[([^\]]*)\]\[([^\]]*)\]").unwrap();
    for cap in full_re.captures_iter(&non_code) {
        let alt = cap.get(1).map_or("", |m| m.as_str());
        let lbl = cap.get(2).map_or("", |m| m.as_str());
        let key = if lbl.trim().is_empty() {
            normalize_md_label(alt)
        } else {
            normalize_md_label(lbl)
        };
        if let Some((_, _, raw_url)) = defs.get(&key) {
            found.push((key, unwrap_md_url(raw_url).to_owned()));
        }
    }
    let short_re = regex::Regex::new(r"!\[([^\]]+)\](?:[^(\[]|$)").unwrap();
    for cap in short_re.captures_iter(&non_code) {
        let key = normalize_md_label(cap.get(1).map_or("", |m| m.as_str()));
        if let Some((_, _, raw_url)) = defs.get(&key) {
            found.push((key, unwrap_md_url(raw_url).to_owned()));
        }
    }
    found
}

fn encode_image_path(target: &str) -> String {
    target
        .split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for ch in seg.chars() {
                if ch.is_whitespace() || matches!(ch, '(' | ')' | '<' | '>' | '#' | '?' | '%' | '"')
                {
                    let mut buf = [0u8; 4];
                    for &b in ch.encode_utf8(&mut buf).as_bytes() {
                        use std::fmt::Write as _;
                        let _ = write!(&mut out, "%{b:02X}");
                    }
                } else {
                    out.push(ch);
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn rewrite_image_target(raw: &str, targets: &HashMap<String, String>) -> Option<String> {
    let wrapped = raw.starts_with('<') && raw.ends_with('>');
    let inner = if wrapped { &raw[1..raw.len() - 1] } else { raw };
    let artifact_path = image_path_of(inner)?;
    let mapped = targets.get(&artifact_path)?;
    if mapped == &artifact_path {
        return None;
    }
    let suffix = match inner.find(['?', '#']) {
        Some(idx) => &inner[idx..],
        None => "",
    };
    let next = format!("{mapped}{suffix}");
    if wrapped && !next.contains(['<', '>', '\r', '\n']) {
        Some(format!("<{next}>"))
    } else {
        Some(format!("{}{suffix}", encode_image_path(mapped)))
    }
}

/// Rewrites inline Markdown image targets (`![alt](target)`) whose resolved artifact path appears
/// in `targets`, skipping fenced/indented code blocks and inline code spans.
pub(crate) fn rewrite_inline_markdown_images(
    markdown: &str,
    targets: &HashMap<String, String>,
) -> String {
    if targets.is_empty() {
        return markdown.to_owned();
    }
    let mut block_code_ranges: Vec<(usize, usize)> = Vec::new();
    for block in markdown_blocks(markdown) {
        if block.kind == "FencedCode" || block.kind == "CodeBlock" {
            block_code_ranges.push((block.from_byte, block.to_byte));
        }
    }
    let in_block_code = |byte_pos: usize| {
        block_code_ranges
            .iter()
            .any(|&(s, e)| byte_pos >= s && byte_pos < e)
    };

    // Collect inline code spans outside block code.
    let mut inline_code_ranges: Vec<(usize, usize)> = Vec::new();
    let bytes = markdown.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if in_block_code(idx) {
            idx += 1;
            continue;
        }
        if bytes[idx] == b'`' {
            let start = idx;
            let mut ticks = 0usize;
            while idx + ticks < bytes.len() && bytes[idx + ticks] == b'`' {
                ticks += 1;
            }
            let mut j = idx + ticks;
            let mut closed = None;
            while j + ticks <= bytes.len() {
                if bytes[j..j + ticks].iter().all(|&b| b == b'`')
                    && bytes.get(j + ticks) != Some(&b'`')
                {
                    closed = Some(j + ticks);
                    break;
                }
                j += 1;
            }
            if let Some(end) = closed {
                inline_code_ranges.push((start, end));
                idx = end;
                continue;
            }
            idx += ticks;
            continue;
        }
        idx += 1;
    }

    let in_any_code = |byte_pos: usize| {
        block_code_ranges
            .iter()
            .chain(inline_code_ranges.iter())
            .any(|&(s, e)| byte_pos >= s && byte_pos < e)
    };

    let re = regex::Regex::new(r"!\[[^\]]*\]\(([^)\r\n]+)\)").unwrap();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for cap in re.captures_iter(markdown) {
        let Some(whole) = cap.get(0) else {
            continue;
        };
        if in_any_code(whole.start()) {
            continue;
        }
        let Some(inner_m) = cap.get(1) else {
            continue;
        };
        let raw_inner = inner_m.as_str();
        let lead_ws = raw_inner.len() - raw_inner.trim_start().len();
        let trimmed = raw_inner.trim_start();
        let target_len = if trimmed.starts_with('<') {
            trimmed.find('>').map(|i| i + 1).unwrap_or(trimmed.len())
        } else {
            trimmed.find(char::is_whitespace).unwrap_or(trimmed.len())
        };
        let raw_target = &trimmed[..target_len];
        if let Some(replacement) = rewrite_image_target(raw_target, targets) {
            let from = inner_m.start() + lead_ws;
            let to = from + target_len;
            edits.push((from, to, replacement));
        }
    }

    let defs = parse_link_ref_definitions(markdown);
    let used_ref_keys: HashSet<String> = extract_reference_image_targets(markdown)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    for key in used_ref_keys {
        if let Some((from, to, raw_url)) = defs.get(&key)
            && let Some(replacement) = rewrite_image_target(raw_url, targets)
        {
            edits.push((*from, *to, replacement));
        }
    }

    if edits.is_empty() {
        return markdown.to_owned();
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = markdown.to_owned();
    for (from, to, repl) in edits {
        out.replace_range(from..to, &repl);
    }
    out
}

/// Validates Markdown content (inline + reference images and `kettu://` diagram embeds) for native
/// `writeContent`.
pub(crate) fn check_document_for_write(
    markdown: &str,
    existing_paths: &HashSet<String>,
) -> Result<(), &'static str> {
    let mut all_targets = extract_inline_image_targets(markdown);
    for (_, target) in extract_reference_image_targets(markdown) {
        all_targets.push(target);
    }
    let mut diagram_keys: HashSet<String> = HashSet::new();
    for target in all_targets {
        if target.to_ascii_lowercase().starts_with("kettu:") {
            let Some((id, page)) = parse_diagram_ref(&target) else {
                return Err("invalid_request");
            };
            let key = match page {
                Some(p) => format!("{id}#{p}"),
                None => id,
            };
            diagram_keys.insert(key);
            if diagram_keys.len() > MAX_EMBEDDED_DIAGRAMS {
                return Err("invalid_request");
            }
            continue;
        }
        let Some(path) = image_path_of(&target) else {
            return Err("invalid_request");
        };
        if !is_image_path(&path) || !existing_paths.contains(&path) {
            return Err("invalid_request");
        }
    }
    Ok(())
}

/// Re-anchors node-anchored diagram comment threads against the head `diagram.json` version,
/// matching `currentNodeAnchors` in `src/agent-host/artifacts/node-anchors.ts`.
pub(crate) fn reanchor_node_threads(
    diagram_text: Option<&str>,
    head: i64,
    threads: &mut [CommentThreadRow],
) -> Vec<(String, CommentAnchor)> {
    let parsed_pages: Vec<Value> = diagram_text
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| v.get("pages").and_then(Value::as_array).cloned())
        .unwrap_or_default();

    let mut moved = Vec::new();
    for thread in threads.iter_mut() {
        if !thread.anchor.has_nodes || thread.anchor.version == head {
            continue;
        }
        let nodes_obj = thread
            .anchor
            .raw_extra
            .as_ref()
            .and_then(|m| m.get("nodes"))
            .and_then(Value::as_object);
        let page_id = nodes_obj
            .and_then(|o| o.get("page"))
            .and_then(Value::as_str);
        let node_ids: Vec<&str> = nodes_obj
            .and_then(|o| o.get("ids"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        let page_pos = page_id.and_then(|pid| {
            parsed_pages
                .iter()
                .position(|p| p.get("id").and_then(Value::as_str) == Some(pid))
        });
        let found_page = page_pos.and_then(|idx| parsed_pages.get(idx));
        let first_node = found_page
            .and_then(|p| p.get("nodes").and_then(Value::as_array))
            .and_then(|nodes| {
                nodes.iter().find(|n| {
                    n.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|nid| node_ids.contains(&nid))
                })
            });

        thread.anchor.version = head;
        if let (Some(idx), Some(page)) = (page_pos, found_page) {
            let pname = page
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            thread.anchor.page = Some(CommentPageRef {
                number: (idx + 1) as i64,
                name: pname,
            });
        }
        if let Some(node) = first_node {
            let text = node.get("text").and_then(Value::as_str).unwrap_or("");
            thread.anchor.text = node_name(text, SNIPPET_CHARS);
            thread.anchor.missing = false;
        } else {
            thread.anchor.missing = true;
        }
        moved.push((thread.id.clone(), thread.anchor.clone()));
    }
    moved
}

pub(crate) fn find_document_anchor(
    markdown: &str,
    old_utf16_offset: i64,
    tag: &str,
    anchor_text: &str,
) -> Option<i64> {
    let blocks: Vec<MdBlock> = markdown_blocks(markdown)
        .into_iter()
        .filter(|b| b.kind != "LinkReference" && block_tag(b.kind) == tag)
        .collect();
    if anchor_text.is_empty() {
        return blocks
            .iter()
            .find(|b| b.from_u16 as i64 == old_utf16_offset)
            .map(|b| b.from_u16 as i64);
    }
    let words: Vec<String> = blocks
        .iter()
        .map(|b| {
            snippet(
                &plain_words(&markdown[b.from_byte..b.to_byte]),
                SNIPPET_CHARS,
            )
        })
        .collect();

    let nearest = |lead: &str| -> Option<i64> {
        let mut best: Option<(i64, i64)> = None;
        for (i, b) in blocks.iter().enumerate() {
            if !words[i].starts_with(lead) {
                continue;
            }
            let dist = (b.from_u16 as i64 - old_utf16_offset).abs();
            if best.is_none_or(|(_, bd)| dist < bd) {
                best = Some((b.from_u16 as i64, dist));
            }
        }
        best.map(|(off, _)| off)
    };

    let lead: String = anchor_text.chars().take(24).collect();
    if let Some(found) = nearest(anchor_text).or_else(|| {
        if lead == anchor_text {
            None
        } else {
            nearest(&lead)
        }
    }) {
        return Some(found);
    }

    let kept_len = anchor_text.chars().count();
    let shared_words = |a: &str, b: &str| -> f64 {
        let count_words = |t: &str| -> (HashMap<String, usize>, usize) {
            let mut m = HashMap::new();
            let mut total = 0usize;
            for w in t.to_lowercase().split_whitespace() {
                if !w.is_empty() {
                    *m.entry(w.to_owned()).or_insert(0) += 1;
                    total += 1;
                }
            }
            (m, total)
        };
        let (left, l_sz) = count_words(a);
        let (right, r_sz) = count_words(b);
        let mut common = 0usize;
        for (w, n) in &left {
            if let Some(rn) = right.get(w) {
                common += (*n).min(*rn);
            }
        }
        common as f64 / l_sz.max(r_sz).max(1) as f64
    };

    let mut best: Option<(i64, f64, i64)> = None;
    for (i, b) in blocks.iter().enumerate() {
        let prefix: String = words[i].chars().take(kept_len).collect();
        let share = shared_words(anchor_text, &prefix);
        if share < 0.6 {
            continue;
        }
        let dist = (b.from_u16 as i64 - old_utf16_offset).abs();
        let better = match best {
            None => true,
            Some((_, bs, bd)) => share > bs || ((share - bs).abs() < f64::EPSILON && dist < bd),
        };
        if better {
            best = Some((b.from_u16 as i64, share, dist));
        }
    }
    if let Some((off, _, _)) = best {
        return Some(off);
    }

    let needle = anchor_text.trim();
    if needle.chars().count() >= 2 {
        let full_words: Vec<String> = blocks
            .iter()
            .map(|b| plain_words(&markdown[b.from_byte..b.to_byte]))
            .collect();
        let lower_needle = needle.to_lowercase();
        for ci in [false, true] {
            let mut hit: Option<(i64, i64)> = None;
            for (i, b) in blocks.iter().enumerate() {
                let matched = if ci {
                    full_words[i].to_lowercase().contains(&lower_needle)
                } else {
                    full_words[i].contains(needle)
                };
                if !matched {
                    continue;
                }
                let dist = (b.from_u16 as i64 - old_utf16_offset).abs();
                if hit.is_none_or(|(_, bd)| dist < bd) {
                    hit = Some((b.from_u16 as i64, dist));
                }
            }
            if let Some((off, _)) = hit {
                return Some(off);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Slides projection
// ---------------------------------------------------------------------------

fn flatten_bullets(raw: Option<&Value>, into: &mut Vec<String>) {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return;
    };
    for item in arr {
        if into.len() >= MAX_SLIDE_BULLETS {
            return;
        }
        if let Some(s) = item.as_str() {
            let line = sanitize_line(s, 400);
            if !line.is_empty() {
                into.push(line);
            }
        } else if let Some(obj) = item.as_object() {
            if let Some(s) = obj.get("text").and_then(Value::as_str) {
                let line = sanitize_line(s, 400);
                if !line.is_empty() {
                    into.push(line);
                }
            }
            if let Some(subs) = obj.get("bullets").and_then(Value::as_array) {
                for sub in subs {
                    if into.len() >= MAX_SLIDE_BULLETS {
                        return;
                    }
                    if let Some(sub_str) = sub.as_str() {
                        let sub_line = sanitize_line(sub_str, 360);
                        if !sub_line.is_empty() {
                            into.push(format!("  \u{2022} {sub_line}"));
                        }
                    }
                }
            }
        }
    }
}

fn extract_slide_column(raw: Option<&Value>) -> Value {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return Value::Null;
    };
    let heading = obj
        .get("heading")
        .and_then(Value::as_str)
        .map(|s| sanitize_line(s, 160))
        .filter(|s| !s.is_empty());
    let text = obj
        .get("text")
        .and_then(Value::as_str)
        .map(|s| sanitize_line(s, 400))
        .filter(|s| !s.is_empty());
    let mut bullets = Vec::new();
    flatten_bullets(obj.get("bullets"), &mut bullets);
    if heading.is_none() && text.is_none() && bullets.is_empty() {
        return Value::Null;
    }
    json!({ "heading": heading, "text": text, "bullets": bullets })
}

pub(crate) fn extract_slides_content(text: &str, files: &[StoredFile]) -> Value {
    let Ok(Value::Object(deck)) = serde_json::from_str::<Value>(text) else {
        return json!({ "kind": "empty", "reason": "invalid_content" });
    };
    let Some(raw_slides) = deck.get("slides").and_then(Value::as_array) else {
        return json!({ "kind": "empty", "reason": "invalid_content" });
    };
    let available_images: HashSet<&str> = files
        .iter()
        .filter(|f| is_image_path(&f.path))
        .map(|f| f.path.as_str())
        .collect();

    let mut slides = Vec::new();
    for (i, raw_s) in raw_slides.iter().take(MAX_SLIDES).enumerate() {
        let Some(s) = raw_s.as_object() else {
            continue;
        };
        let layout_str = s
            .get("layout")
            .and_then(Value::as_str)
            .map(|v| sanitize_line(v, 32))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "blank".to_owned());
        let mut title = s
            .get("title")
            .and_then(Value::as_str)
            .map(|v| sanitize_line(v, 200))
            .filter(|v| !v.is_empty());
        let mut subtitle = s
            .get("subtitle")
            .and_then(Value::as_str)
            .map(|v| sanitize_line(v, 300))
            .filter(|v| !v.is_empty());
        let mut bullets: Vec<String> = Vec::new();
        let mut quote: Option<String> = None;
        let mut attribution: Option<String> = None;
        let mut stats: Vec<Value> = Vec::new();
        let mut columns: Vec<String> = Vec::new();
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut image: Option<String> = None;
        let mut image_alt: Option<String> = None;
        let mut images: Vec<Value> = Vec::new();
        let mut seen_images: HashSet<String> = HashSet::new();
        let mut left_column = Value::Null;
        let mut right_column = Value::Null;

        let mut push_image = |raw_path: Option<&Value>, raw_alt: Option<&Value>| {
            let Some(p) = raw_path.and_then(Value::as_str) else {
                return;
            };
            if !is_image_path(p) || !available_images.contains(p) {
                return;
            }
            let alt = raw_alt
                .and_then(Value::as_str)
                .map(|v| sanitize_line(v, 240))
                .filter(|v| !v.is_empty());
            if image.is_none() {
                image = Some(p.to_owned());
                image_alt = alt.clone();
            }
            if !seen_images.contains(p) && images.len() < MAX_SLIDE_IMAGES {
                seen_images.insert(p.to_owned());
                images.push(json!({ "path": p, "alt": alt }));
            }
        };

        match s.get("layout").and_then(Value::as_str) {
            Some("bullets") => {
                flatten_bullets(s.get("bullets"), &mut bullets);
                push_image(s.get("image"), s.get("alt"));
            }
            Some("two-column") => {
                left_column = extract_slide_column(s.get("left"));
                right_column = extract_slide_column(s.get("right"));
                for col_val in [s.get("left"), s.get("right")] {
                    let Some(col) = col_val.and_then(Value::as_object) else {
                        continue;
                    };
                    if let Some(h) = col.get("heading").and_then(Value::as_str) {
                        let hs = sanitize_line(h, 160);
                        if !hs.is_empty() && bullets.len() < MAX_SLIDE_BULLETS {
                            bullets.push(format!("[{hs}]"));
                        }
                    }
                    if let Some(body) = col.get("text").and_then(Value::as_str) {
                        let bs = sanitize_line(body, 400);
                        if !bs.is_empty() && bullets.len() < MAX_SLIDE_BULLETS {
                            bullets.push(bs);
                        }
                    }
                    flatten_bullets(col.get("bullets"), &mut bullets);
                }
            }
            Some("image") => {
                let cap_raw = s.get("caption").or_else(|| s.get("alt"));
                if let Some(c) = cap_raw.and_then(Value::as_str) {
                    let cs = sanitize_line(c, 300);
                    if !cs.is_empty() {
                        subtitle = Some(cs);
                    }
                }
                push_image(s.get("image"), s.get("alt").or_else(|| s.get("caption")));
            }
            Some("quote") => {
                quote = s
                    .get("quote")
                    .and_then(Value::as_str)
                    .map(|v| sanitize_line(v, 800))
                    .filter(|v| !v.is_empty());
                attribution = s
                    .get("attribution")
                    .and_then(Value::as_str)
                    .map(|v| sanitize_line(v, 200))
                    .filter(|v| !v.is_empty());
            }
            Some("stats") => {
                if let Some(arr) = s.get("stats").and_then(Value::as_array) {
                    for st in arr.iter().take(MAX_SLIDE_STATS) {
                        let Some(so) = st.as_object() else {
                            continue;
                        };
                        let val = so
                            .get("value")
                            .and_then(Value::as_str)
                            .map(|v| sanitize_line(v, 80))
                            .unwrap_or_default();
                        if val.is_empty() {
                            continue;
                        }
                        let label = so
                            .get("label")
                            .and_then(Value::as_str)
                            .map(|v| sanitize_line(v, 120))
                            .filter(|v| !v.is_empty());
                        stats.push(json!({ "value": val, "label": label }));
                    }
                }
            }
            Some("table") => {
                if let Some(cols) = s.get("columns").and_then(Value::as_array) {
                    for c in cols.iter().take(MAX_SLIDE_TABLE_COLS) {
                        columns.push(sanitize_line(c.as_str().unwrap_or(""), 120));
                    }
                }
                if let Some(rs) = s.get("rows").and_then(Value::as_array) {
                    for r in rs.iter().take(MAX_SLIDE_TABLE_ROWS) {
                        let Some(cells) = r.as_array() else {
                            continue;
                        };
                        rows.push(
                            cells
                                .iter()
                                .take(MAX_SLIDE_TABLE_COLS)
                                .map(|c| sanitize_line(c.as_str().unwrap_or(""), 160))
                                .collect(),
                        );
                    }
                }
            }
            _ => {}
        }

        if let Some(els) = s.get("elements").and_then(Value::as_array) {
            for el in els.iter().take(20) {
                let Some(eo) = el.as_object() else {
                    continue;
                };
                match eo.get("type").and_then(Value::as_str) {
                    Some("text" | "shape") => {
                        if let Some(t) = eo.get("text").and_then(Value::as_str) {
                            let line = sanitize_line(t, 400);
                            if line.is_empty() {
                                continue;
                            }
                            if eo.get("type").and_then(Value::as_str) == Some("text")
                                && eo.get("role").and_then(Value::as_str) == Some("title")
                                && title.is_none()
                            {
                                title = Some(line);
                            } else if bullets.len() < MAX_SLIDE_BULLETS {
                                bullets.push(line);
                            }
                        }
                    }
                    Some("image") => push_image(eo.get("image"), eo.get("alt")),
                    _ => {}
                }
            }
        }

        let notes = s
            .get("notes")
            .and_then(Value::as_str)
            .map(|v| sanitize_multiline(v, 1500).0.trim().to_owned())
            .filter(|v| !v.is_empty());

        slides.push(json!({
            "index": i + 1,
            "layout": layout_str,
            "title": title,
            "subtitle": subtitle,
            "bullets": bullets,
            "quote": quote,
            "attribution": attribution,
            "stats": stats,
            "columns": columns,
            "rows": rows,
            "image": image,
            "imageAlt": image_alt,
            "images": images,
            "leftColumn": left_column,
            "rightColumn": right_column,
            "notes": notes,
        }));
    }

    let deck_title = deck
        .get("title")
        .and_then(Value::as_str)
        .map(|v| sanitize_line(v, 200))
        .filter(|v| !v.is_empty());
    let aspect = match deck.get("aspect").and_then(Value::as_str) {
        Some("16:9") => Some("16:9"),
        Some("4:3") => Some("4:3"),
        _ => None,
    };

    let mut out = Map::new();
    out.insert("kind".into(), json!("slides"));
    out.insert("deckTitle".into(), json!(deck_title));
    out.insert("aspect".into(), json!(aspect));
    out.insert("totalSlides".into(), json!(raw_slides.len()));
    out.insert("truncated".into(), json!(raw_slides.len() > MAX_SLIDES));
    out.insert("slides".into(), Value::Array(slides));
    if utf16_len(text) <= MAX_PREVIEW_CHARS {
        out.insert("rawJson".into(), Value::String(text.to_owned()));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// Sheet projection
// ---------------------------------------------------------------------------

fn parse_cell_ref(address: &str) -> Option<(usize, usize)> {
    let bytes = address.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_uppercase() {
        i += 1;
    }
    if i == 0 || i > 3 || i == bytes.len() {
        return None;
    }
    let digits = &address[i..];
    if digits.len() > 5 || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut col = 0usize;
    for &b in &bytes[..i] {
        col = col * 26 + usize::from(b - b'A' + 1);
    }
    let row: usize = digits.parse().ok()?;
    if col == 0 || col > 256 || row == 0 || row > 10_000 {
        return None;
    }
    Some((col - 1, row - 1))
}

fn col_index_to_letters(index: usize) -> String {
    let mut n = index + 1;
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    out
}

fn format_cell_input(input: &Value) -> String {
    match input {
        Value::Null => String::new(),
        Value::String(s) => sanitize_line(s, MAX_CELL_CHARS),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64()
                && f.is_finite()
            {
                f.to_string()
            } else {
                String::new()
            }
        }
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
        Value::Object(obj) => {
            if let Some(v) = obj.get("v")
                && !v.is_null()
            {
                return format_cell_input(v);
            }
            if let Some(f) = obj.get("f").and_then(Value::as_str)
                && !f.trim().is_empty()
            {
                return sanitize_line(f, MAX_CELL_CHARS);
            }
            String::new()
        }
        Value::Array(_) => String::new(),
    }
}

pub(crate) fn extract_sheet_content(text: &str) -> Value {
    let Ok(Value::Object(book)) = serde_json::from_str::<Value>(text) else {
        return json!({ "kind": "empty", "reason": "invalid_content" });
    };
    let Some(raw_sheets) = book.get("sheets").and_then(Value::as_array) else {
        return json!({ "kind": "empty", "reason": "invalid_content" });
    };
    let mut sheets = Vec::new();
    for raw_sheet in raw_sheets.iter().take(MAX_SHEETS) {
        let Some(sheet) = raw_sheet.as_object() else {
            continue;
        };
        let name = sheet
            .get("name")
            .and_then(Value::as_str)
            .map(|s| sanitize_line(s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Sheet".to_owned());
        let mut max_row: isize = -1;
        let mut max_col: isize = -1;
        let mut grid: HashMap<(usize, usize), String> = HashMap::new();
        if let Some(cells) = sheet.get("cells").and_then(Value::as_object) {
            for (addr, raw_val) in cells {
                let Some((col, row)) = parse_cell_ref(addr) else {
                    continue;
                };
                if row as isize > max_row {
                    max_row = row as isize;
                }
                if col as isize > max_col {
                    max_col = col as isize;
                }
                if row < MAX_SHEET_ROWS && col < MAX_SHEET_COLS {
                    let formatted = format_cell_input(raw_val);
                    if !formatted.is_empty() {
                        grid.insert((row, col), formatted);
                    }
                }
            }
        }
        let total_rows = (max_row + 1).max(0) as usize;
        let total_cols = (max_col + 1).max(0) as usize;
        let shown_rows = total_rows.min(MAX_SHEET_ROWS);
        let shown_cols = total_cols.min(MAX_SHEET_COLS);
        let headers: Vec<String> = (0..shown_cols).map(col_index_to_letters).collect();
        let mut rows = Vec::with_capacity(shown_rows);
        for r in 0..shown_rows {
            let mut row_cells = Vec::with_capacity(shown_cols);
            for c in 0..shown_cols {
                row_cells.push(grid.get(&(r, c)).cloned().unwrap_or_default());
            }
            rows.push(row_cells);
        }
        sheets.push(json!({
            "name": name,
            "headers": headers,
            "rows": rows,
            "totalRows": total_rows,
            "totalCols": total_cols,
            "truncated": total_rows > MAX_SHEET_ROWS || total_cols > MAX_SHEET_COLS,
        }));
    }

    let workbook_title = book
        .get("title")
        .and_then(Value::as_str)
        .map(|s| sanitize_line(s, 200))
        .filter(|s| !s.is_empty());

    let mut out = Map::new();
    out.insert("kind".into(), json!("sheet"));
    out.insert("workbookTitle".into(), json!(workbook_title));
    out.insert("totalSheets".into(), json!(raw_sheets.len()));
    out.insert("truncated".into(), json!(raw_sheets.len() > MAX_SHEETS));
    out.insert("sheets".into(), Value::Array(sheets));
    if utf16_len(text) <= MAX_PREVIEW_CHARS {
        out.insert("rawJson".into(), Value::String(text.to_owned()));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// Canvas & Web projection
// ---------------------------------------------------------------------------

fn clamp_coord(v: Option<&Value>) -> i64 {
    let Some(n) = v.and_then(Value::as_f64).filter(|f| f.is_finite()) else {
        return 0;
    };
    n.clamp(-MAX_COORD, MAX_COORD).round() as i64
}

fn clamp_dim(v: Option<&Value>, fallback: i64) -> i64 {
    let Some(n) = v.and_then(Value::as_f64).filter(|f| f.is_finite()) else {
        return fallback;
    };
    n.clamp(MIN_PAGE_DIM, MAX_PAGE_DIM).round() as i64
}

pub(crate) fn project_canvas_doc(doc: &Value, source: &str, seq: i64) -> Option<Value> {
    let obj = doc.as_object()?;
    let raw_canvases = obj.get("canvases")?.as_array()?;
    let raw_pages = obj.get("pages")?.as_array()?;
    let empty_notes = Vec::new();
    let raw_notes = match obj.get("notes") {
        None => &empty_notes,
        Some(v) => v.as_array()?,
    };

    let mut canvases = Vec::new();
    let mut canvas_names: HashMap<String, String> = HashMap::new();
    let mut first_canvas_id: Option<String> = None;
    for item in raw_canvases.iter().take(MAX_CANVASES) {
        let Some(c) = item.as_object() else {
            continue;
        };
        let Some(raw_id) = c.get("id").and_then(Value::as_str) else {
            continue;
        };
        let id = sanitize_line(raw_id, 64);
        if id.is_empty() || canvas_names.contains_key(&id) {
            continue;
        }
        let name = c
            .get("name")
            .and_then(Value::as_str)
            .map(|s| sanitize_line(s, 120))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Canvas".to_owned());
        if first_canvas_id.is_none() {
            first_canvas_id = Some(id.clone());
        }
        canvas_names.insert(id.clone(), name.clone());
        canvases.push(json!({ "id": id, "name": name }));
    }

    let mut pages = Vec::new();
    let mut seen_pages: HashSet<String> = HashSet::new();
    for item in raw_pages.iter().take(MAX_CANVAS_PAGES) {
        let Some(p) = item.as_object() else {
            continue;
        };
        let id = p
            .get("id")
            .and_then(Value::as_str)
            .map(|s| sanitize_line(s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("page-{}", pages.len() + 1));
        if !seen_pages.insert(id.clone()) {
            continue;
        }
        let canvas_id = p
            .get("canvas")
            .and_then(Value::as_str)
            .filter(|cid| canvas_names.contains_key(*cid))
            .map(ToOwned::to_owned)
            .or_else(|| first_canvas_id.clone())
            .unwrap_or_else(|| "default".to_owned());
        if !canvas_names.contains_key(&canvas_id) {
            canvas_names.insert(canvas_id.clone(), "Canvas".to_owned());
            if first_canvas_id.is_none() {
                first_canvas_id = Some(canvas_id.clone());
            }
            canvases.push(json!({ "id": canvas_id, "name": "Canvas" }));
        }
        let canvas_name = canvas_names
            .get(&canvas_id)
            .cloned()
            .unwrap_or_else(|| "Canvas".to_owned());
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .map(|s| sanitize_line(s, 120))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Page {}", pages.len() + 1));
        let file = p
            .get("file")
            .and_then(Value::as_str)
            .map(|s| sanitize_line(s, 200))
            .unwrap_or_default();
        pages.push(json!({
            "id": id,
            "canvasId": canvas_id,
            "canvasName": canvas_name,
            "name": name,
            "file": file,
            "x": clamp_coord(p.get("x")),
            "y": clamp_coord(p.get("y")),
            "width": clamp_dim(p.get("width"), 1280),
            "height": clamp_dim(p.get("height"), 800),
            "locked": p.get("locked").and_then(Value::as_bool) == Some(true),
        }));
    }

    let mut notes = Vec::new();
    let mut seen_notes: HashSet<String> = HashSet::new();
    for item in raw_notes.iter().take(MAX_CANVAS_NOTES) {
        let Some(n) = item.as_object() else {
            continue;
        };
        let kind = n
            .get("kind")
            .and_then(Value::as_str)
            .filter(|k| NOTE_KINDS.contains(k))
            .unwrap_or("text");
        let id = n
            .get("id")
            .and_then(Value::as_str)
            .map(|s| sanitize_line(s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("note-{}", notes.len() + 1));
        if !seen_notes.insert(id.clone()) {
            continue;
        }
        let canvas_id = n
            .get("canvas")
            .and_then(Value::as_str)
            .filter(|cid| canvas_names.contains_key(*cid))
            .map(ToOwned::to_owned)
            .or_else(|| first_canvas_id.clone())
            .unwrap_or_else(|| "default".to_owned());
        let color = n
            .get("color")
            .and_then(Value::as_str)
            .filter(|c| NOTE_COLORS.contains(c))
            .unwrap_or("ink");
        let mut x = clamp_coord(n.get("x"));
        let mut y = clamp_coord(n.get("y"));
        let mut width = clamp_dim(n.get("width"), 200);
        let mut height = 80i64;
        let mut text = String::new();
        if kind == "text" || kind == "sticky" {
            text = n
                .get("text")
                .and_then(Value::as_str)
                .map(|s| sanitize_line(s, 280))
                .unwrap_or_default();
            height = if kind == "sticky" { 140 } else { 48 };
        } else if matches!(kind, "rect" | "ellipse" | "line" | "arrow") {
            let x1 = clamp_coord(n.get("x1"));
            let y1 = clamp_coord(n.get("y1"));
            let x2 = clamp_coord(n.get("x2"));
            let y2 = clamp_coord(n.get("y2"));
            x = x1.min(x2);
            y = y1.min(y2);
            let dx = (x2 - x1).abs();
            let dy = (y2 - y1).abs();
            width = clamp_dim(Some(&json!(dx)), 80);
            height = clamp_dim(Some(&json!(dy)), 60);
        } else if kind == "pen"
            && let Some(pts) = n.get("points").and_then(Value::as_array)
            && pts.len() >= 2
        {
            x = clamp_coord(pts.first());
            y = clamp_coord(pts.get(1));
            width = 120;
            height = 60;
        }
        let by_agent = n
            .get("by")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        notes.push(json!({
            "id": id,
            "canvasId": canvas_id,
            "kind": kind,
            "color": color,
            "text": text,
            "done": n.get("done").and_then(Value::as_bool) == Some(true),
            "locked": n.get("locked").and_then(Value::as_bool) == Some(true),
            "byAgent": by_agent,
            "x": x,
            "y": y,
            "width": width,
            "height": height,
        }));
    }

    Some(json!({
        "kind": "canvas",
        "source": source,
        "legacy": false,
        "seq": seq.max(0),
        "canvases": canvases,
        "pages": pages,
        "notes": notes,
        "totalCanvases": raw_canvases.len(),
        "totalPages": raw_pages.len(),
        "totalNotes": raw_notes.len(),
        "truncated": raw_canvases.len() > MAX_CANVASES
            || raw_pages.len() > MAX_CANVAS_PAGES
            || raw_notes.len() > MAX_CANVAS_NOTES,
    }))
}

pub(crate) fn read_canvas_overview(
    profile: &Path,
    found: &FoundVersion,
    is_latest: bool,
) -> Result<Value, &'static str> {
    let source = if is_latest { "live" } else { "version" };
    let canvas_file = found.files.iter().find(|f| f.path == CANVAS_FILE);
    let Some(cf) = canvas_file else {
        let has_html = found.files.iter().any(|f| is_html_path(&f.path));
        if has_html {
            return Ok(json!({
                "kind": "canvas",
                "source": source,
                "legacy": true,
                "seq": 0,
                "canvases": [],
                "pages": [],
                "notes": [],
                "totalCanvases": 0,
                "totalPages": 0,
                "totalNotes": 0,
                "truncated": false,
            }));
        }
        return Err("request_failed");
    };
    if cf.size.max(0) as usize > MAX_STRUCTURED_BYTES {
        return Ok(json!({
            "kind": "tooLarge",
            "size": cf.size.max(0),
            "maxBytes": MAX_STRUCTURED_BYTES,
        }));
    }
    let bytes = match read_content_bytes(profile, &cf.hash, MAX_STRUCTURED_BYTES) {
        Ok(b) => b,
        Err("text_too_long") => {
            return Ok(json!({
                "kind": "tooLarge",
                "size": cf.size.max(0),
                "maxBytes": MAX_STRUCTURED_BYTES,
            }));
        }
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let parsed: Value = serde_json::from_str(&text).map_err(|_| "request_failed")?;
    project_canvas_doc(&parsed, source, 0).ok_or("request_failed")
}

pub(crate) fn extract_web_overview(profile: &Path, found: &FoundVersion) -> Value {
    let mut total_bytes: i64 = 0;
    let mut html_files = Vec::new();
    for f in &found.files {
        total_bytes = total_bytes.saturating_add(f.size.max(0));
        if is_html_path(&f.path) && html_files.len() < 32 {
            let cleaned = sanitize_line(&f.path, 200);
            if !cleaned.is_empty() {
                html_files.push(cleaned);
            }
        }
    }
    let entry_file = found
        .files
        .iter()
        .find(|f| f.path == ARTIFACT_ENTRY)
        .or_else(|| found.files.first());
    let entry_path = entry_file
        .map(|f| sanitize_line(&f.path, 200))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ARTIFACT_ENTRY.to_owned());

    let raw_html = if let Some(ef) = found.files.iter().find(|f| f.path == ARTIFACT_ENTRY)
        && ef.size.max(0) as usize <= MAX_WEB_HTML_SCAN_CHARS
        && let Ok(bytes) = read_content_bytes(profile, &ef.hash, MAX_WEB_HTML_SCAN_CHARS)
    {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if utf16_len(&text) <= MAX_WEB_HTML_SCAN_CHARS {
            text
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let inspected = inspect_html_source(&entry_path, found.version.version, &raw_html);
    let headings: Vec<Value> = inspected
        .get("headings")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().take(MAX_WEB_HEADINGS).cloned().collect())
        .unwrap_or_default();

    json!({
        "kind": "web",
        "entryPath": entry_path,
        "pageTitle": inspected.get("pageTitle").cloned().unwrap_or(Value::Null),
        "headings": headings,
        "textBlocks": inspected.get("textBlocks").cloned().unwrap_or_else(|| json!([])),
        "params": inspected.get("params").cloned().unwrap_or_else(|| json!([])),
        "elements": inspected.get("elements").cloned().unwrap_or_else(|| json!([])),
        "elementsTruncated": inspected.get("elementsTruncated").cloned().unwrap_or(json!(false)),
        "htmlFiles": html_files,
        "fileCount": found.files.len(),
        "totalBytes": total_bytes,
    })
}

// ---------------------------------------------------------------------------
// Version diff (WireVersionChanges)
// ---------------------------------------------------------------------------

fn changed_paths(before: &[StoredFile], after: &[StoredFile]) -> Vec<String> {
    let old: HashMap<&str, &str> = before
        .iter()
        .map(|f| (f.path.as_str(), f.hash.as_str()))
        .collect();
    let kept: HashSet<&str> = after.iter().map(|f| f.path.as_str()).collect();
    let mut out = Vec::new();
    for f in after {
        if old.get(f.path.as_str()).copied() != Some(f.hash.as_str()) {
            out.push(f.path.clone());
        }
    }
    for f in before {
        if !kept.contains(f.path.as_str()) {
            out.push(f.path.clone());
        }
    }
    out
}

fn heading_slug(heading: &str) -> String {
    let mut filtered = String::new();
    for ch in heading.to_lowercase().chars() {
        if ch.is_alphanumeric() || ch.is_whitespace() || ch == '_' || ch == '-' {
            filtered.push(ch);
        }
    }
    let mut slug = String::new();
    let mut in_dash = false;
    for ch in filtered.trim().chars() {
        if ch.is_whitespace() || ch == '-' {
            if !in_dash {
                slug.push('-');
                in_dash = true;
            }
        } else {
            in_dash = false;
            slug.push(ch);
        }
    }
    let capped: String = slug.chars().take(120).collect();
    let trimmed = capped.trim_end_matches('-');
    if trimmed.is_empty() {
        "section".to_owned()
    } else {
        trimmed.to_owned()
    }
}

struct DocSection {
    heading: Option<String>,
    slug: Option<String>,
    from_byte: usize,
}

fn extract_heading_text(raw: &str, kind: &str) -> String {
    if kind.starts_with("Setext") {
        raw.lines().next().unwrap_or("").trim().to_owned()
    } else {
        let trimmed = raw.trim();
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let rest = trimmed[hashes..].trim();
        rest.trim_end_matches('#').trim_end().to_owned()
    }
}

fn document_sections(markdown: &str) -> Vec<DocSection> {
    let mut sections = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut cur_heading: Option<String> = None;
    let mut cur_slug: Option<String> = None;
    let mut cur_from: usize = 0;

    let close = |sections: &mut Vec<DocSection>,
                 heading: Option<String>,
                 slug: Option<String>,
                 from: usize,
                 end: usize| {
        if heading.is_some() || !markdown[from..end].trim().is_empty() {
            sections.push(DocSection {
                heading,
                slug,
                from_byte: from,
            });
        }
    };

    for block in markdown_blocks(markdown) {
        if !block.kind.contains("Heading") {
            continue;
        }
        let heading = extract_heading_text(&markdown[block.from_byte..block.to_byte], block.kind);
        if heading.is_empty() {
            continue;
        }
        close(
            &mut sections,
            cur_heading.take(),
            cur_slug.take(),
            cur_from,
            block.from_byte,
        );
        let base = heading_slug(&heading);
        let slug = if !used_ids.contains(&base) {
            used_ids.insert(base.clone());
            counts.insert(base.clone(), 0);
            base
        } else {
            let c = counts.entry(base.clone()).or_insert(0);
            loop {
                *c += 1;
                let cand = format!("{base}-{c}");
                if used_ids.insert(cand.clone()) {
                    break cand;
                }
            }
        };
        cur_heading = Some(heading);
        cur_slug = Some(slug);
        cur_from = block.from_byte;
    }
    close(
        &mut sections,
        cur_heading,
        cur_slug,
        cur_from,
        markdown.len(),
    );
    sections
}

fn compare_documents_summary(before: &str, after: &str) -> Vec<(Option<String>, usize)> {
    let a: Vec<(usize, &str)> = markdown_blocks(before)
        .into_iter()
        .map(|b| (b.from_byte, before[b.from_byte..b.to_byte].trim()))
        .collect();
    let b: Vec<(usize, &str)> = markdown_blocks(after)
        .into_iter()
        .map(|blk| (blk.from_byte, after[blk.from_byte..blk.to_byte].trim()))
        .collect();

    let mut start = 0usize;
    while start < a.len() && start < b.len() && a[start].1 == b[start].1 {
        start += 1;
    }
    let mut end_a = a.len();
    let mut end_b = b.len();
    while end_a > start && end_b > start && a[end_a - 1].1 == b[end_b - 1].1 {
        end_a -= 1;
        end_b -= 1;
    }
    let mut pairs: Vec<(usize, usize)> = (0..start).map(|i| (i, i)).collect();
    let n = end_a - start;
    let m = end_b - start;
    if n > 0 && m > 0 && n * m <= MAX_DIFF_PAIRS {
        let mut table = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                table[i][j] = if a[start + i].1 == b[start + j].1 {
                    table[i + 1][j + 1] + 1
                } else {
                    table[i + 1][j].max(table[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if a[start + i].1 == b[start + j].1 {
                pairs.push((start + i, start + j));
                i += 1;
                j += 1;
            } else if table[i + 1][j] >= table[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    for k in 0..(a.len() - end_a) {
        pairs.push((end_a + k, end_b + k));
    }
    pairs.push((a.len(), b.len()));

    let sections_after = document_sections(after);
    let section_at = |offset: usize| -> Option<String> {
        let mut slug = None;
        for sec in &sections_after {
            if sec.from_byte > offset {
                break;
            }
            slug = sec.slug.clone();
        }
        slug
    };

    let mut counts: HashMap<Option<String>, usize> = HashMap::new();
    let (mut i, mut j) = (0usize, 0usize);
    for (ma, mb) in pairs {
        if ma > i || mb > j {
            let removed = ma - i;
            let added = mb - j;
            for k in 0..added {
                let s = section_at(b[j + k].0);
                *counts.entry(s).or_insert(0) += 1;
            }
            let at = if mb < b.len() { b[mb].0 } else { after.len() };
            for _ in added..removed {
                let s = section_at(at.saturating_sub(1));
                *counts.entry(s).or_insert(0) += 1;
            }
        }
        i = ma + 1;
        j = mb + 1;
    }

    let mut out = Vec::new();
    let mut kept_slugs: HashSet<String> = HashSet::new();
    for sec in &sections_after {
        if let Some(s) = &sec.slug {
            kept_slugs.insert(s.clone());
        }
        if let Some(&cnt) = counts.get(&sec.slug) {
            out.push((sec.heading.clone(), cnt));
        }
    }
    for sec in document_sections(before) {
        if let Some(slug) = sec.slug
            && !kept_slugs.contains(&slug)
        {
            out.push((sec.heading, 0));
        }
    }
    out
}

fn slide_title_of(slide: &Value) -> Option<String> {
    let obj = slide.as_object()?;
    if let Some(t) = obj.get("title").and_then(Value::as_str) {
        let cleaned = sanitize_line(t, 80);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    if let Some(els) = obj.get("elements").and_then(Value::as_array) {
        for el in els {
            if let Some(eo) = el.as_object()
                && eo.get("type").and_then(Value::as_str) == Some("text")
                && eo.get("role").and_then(Value::as_str) == Some("title")
                && let Some(t) = eo.get("text").and_then(Value::as_str)
            {
                let cleaned = sanitize_line(t, 80);
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn compare_decks_summary(before: &str, after: &str) -> Option<Vec<(usize, Option<String>)>> {
    let old: Value = serde_json::from_str(before).ok()?;
    let now: Value = serde_json::from_str(after).ok()?;
    let old_slides = old.get("slides")?.as_array()?;
    let now_slides = now.get("slides")?.as_array()?;
    let mut out = Vec::new();
    for (idx, slide) in now_slides.iter().enumerate() {
        if old_slides.get(idx) != Some(slide) {
            out.push((idx + 1, slide_title_of(slide)));
        }
    }
    Some(out)
}

fn compare_sheets_summary(before: &str, after: &str) -> Option<Vec<(String, String)>> {
    let old: Value = serde_json::from_str(before).ok()?;
    let now: Value = serde_json::from_str(after).ok()?;
    let old_sheets = old.get("sheets")?.as_array()?;
    let now_sheets = now.get("sheets")?.as_array()?;
    let old_by_name: HashMap<&str, &Map<String, Value>> = old_sheets
        .iter()
        .filter_map(|s| {
            let o = s.as_object()?;
            let name = o.get("name")?.as_str()?;
            Some((name, o))
        })
        .collect();
    let mut ranges = Vec::new();
    for sheet in now_sheets {
        let Some(o) = sheet.as_object() else {
            continue;
        };
        let Some(name) = o.get("name").and_then(Value::as_str) else {
            continue;
        };
        let now_cells = o.get("cells").and_then(Value::as_object);
        let old_cells = old_by_name
            .get(name)
            .and_then(|os| os.get("cells"))
            .and_then(Value::as_object);
        let mut min_r = usize::MAX;
        let mut max_r = 0usize;
        let mut min_c = usize::MAX;
        let mut max_c = 0usize;
        let mut any = false;
        let mut all_keys: HashSet<&str> = HashSet::new();
        if let Some(m) = now_cells {
            for k in m.keys() {
                all_keys.insert(k.as_str());
            }
        }
        if let Some(m) = old_cells {
            for k in m.keys() {
                all_keys.insert(k.as_str());
            }
        }
        for key in all_keys {
            let nv = now_cells.and_then(|m| m.get(key));
            let ov = old_cells.and_then(|m| m.get(key));
            if nv != ov
                && let Some((c, r)) = parse_cell_ref(key)
            {
                any = true;
                min_r = min_r.min(r);
                max_r = max_r.max(r);
                min_c = min_c.min(c);
                max_c = max_c.max(c);
            }
        }
        if any {
            let start = format!("{}{}", col_index_to_letters(min_c), min_r + 1);
            let end = format!("{}{}", col_index_to_letters(max_c), max_r + 1);
            let range = if start == end {
                start
            } else {
                format!("{start}:{end}")
            };
            ranges.push((name.to_owned(), range));
        }
    }
    Some(ranges)
}

pub(crate) fn compute_version_changes(
    profile: &Path,
    before: &FoundVersion,
    after: &FoundVersion,
) -> (Value, Value) {
    let from = before.version.version;
    let to = after.version.version;
    if from == to || from < 1 || to < 1 {
        return (Value::Null, Value::Null);
    }
    let paths = changed_paths(&before.files, &after.files);
    if paths.is_empty() {
        return (Value::Null, Value::Null);
    }
    let changed_set: HashSet<&str> = paths.iter().map(String::as_str).collect();

    let read_file_text = |found: &FoundVersion, path: &str| -> Option<String> {
        let f = found.files.iter().find(|item| item.path == path)?;
        let bytes = read_content_bytes(profile, &f.hash, MAX_INLINE_FILE_BYTES).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };

    if let Some(canvas_text) = read_file_text(after, CANVAS_FILE)
        && let Ok(Value::Object(doc)) = serde_json::from_str::<Value>(&canvas_text)
        && let Some(pages) = doc.get("pages").and_then(Value::as_array)
    {
        let mut items = Vec::new();
        let mut targets = Vec::new();
        let mut total = 0usize;
        for p in pages {
            let Some(po) = p.as_object() else {
                continue;
            };
            let Some(file) = po.get("file").and_then(Value::as_str) else {
                continue;
            };
            if !changed_set.contains(file) {
                continue;
            }
            total += 1;
            if items.len() < MAX_CHANGE_ITEMS {
                let frame_name = po
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|s| sanitize_line(s, 100))
                    .filter(|s| !s.is_empty());
                let frame_file = sanitize_line(file, 200);
                let frame_file_opt = if frame_file.is_empty() {
                    None
                } else {
                    Some(frame_file)
                };
                let label = frame_name
                    .clone()
                    .or_else(|| frame_file_opt.clone())
                    .unwrap_or_default();
                if !label.is_empty() {
                    items.push(json!(label));
                    let mut t = Map::new();
                    t.insert("label".into(), json!(label));
                    if let Some(ff) = frame_file_opt {
                        t.insert("frameFile".into(), json!(ff));
                    }
                    if let Some(fnm) = frame_name {
                        t.insert("frameName".into(), json!(fnm));
                    }
                    targets.push(Value::Object(t));
                }
            }
        }
        if total > 0 {
            return (
                json!({
                    "from": from,
                    "to": to,
                    "kind": "frames",
                    "count": total,
                    "items": items,
                    "targets": targets,
                    "truncated": total > MAX_CHANGE_ITEMS,
                }),
                Value::Null,
            );
        }
    }

    if let Some(type_info) = &after.type_info {
        match type_info.name.as_str() {
            "document" if changed_set.contains(DOCUMENT_ENTRY) => {
                if let (Some(bt), Some(at)) = (
                    read_file_text(before, DOCUMENT_ENTRY),
                    read_file_text(after, DOCUMENT_ENTRY),
                ) {
                    let sections = compare_documents_summary(&bt, &at);
                    if !sections.is_empty() {
                        let mut items = Vec::new();
                        let mut targets = Vec::new();
                        for (raw_h, passages) in sections.iter().take(MAX_CHANGE_ITEMS) {
                            let clean_h = raw_h
                                .as_deref()
                                .map(|s| sanitize_line(s, 80))
                                .unwrap_or_default();
                            let heading = if clean_h.is_empty() {
                                "Intro".to_owned()
                            } else {
                                clean_h.clone()
                            };
                            let label = if *passages > 0 {
                                format!("{heading} ({passages})")
                            } else {
                                heading
                            };
                            items.push(json!(label));
                            let mut t = Map::new();
                            t.insert("label".into(), json!(label));
                            if !clean_h.is_empty() {
                                t.insert("heading".into(), json!(clean_h));
                            }
                            targets.push(Value::Object(t));
                        }
                        return (
                            json!({
                                "from": from,
                                "to": to,
                                "kind": "sections",
                                "count": sections.len(),
                                "items": items,
                                "targets": targets,
                                "truncated": sections.len() > MAX_CHANGE_ITEMS,
                            }),
                            Value::Null,
                        );
                    }
                }
            }
            "slides" if changed_set.contains(SLIDES_ENTRY) => {
                if let (Some(bt), Some(at)) = (
                    read_file_text(before, SLIDES_ENTRY),
                    read_file_text(after, SLIDES_ENTRY),
                ) && let Some(slides) = compare_decks_summary(&bt, &at)
                    && !slides.is_empty()
                {
                    let mut items = Vec::new();
                    let mut targets = Vec::new();
                    for (num, title) in slides.iter().take(MAX_CHANGE_ITEMS) {
                        let clean_t = title
                            .as_deref()
                            .map(|s| sanitize_line(s, 80))
                            .unwrap_or_default();
                        let label = if clean_t.is_empty() {
                            format!("#{num}")
                        } else {
                            format!("#{num} {clean_t}")
                        };
                        items.push(json!(label));
                        targets.push(json!({
                            "label": label,
                            "slideNumber": num,
                        }));
                    }
                    return (
                        json!({
                            "from": from,
                            "to": to,
                            "kind": "slides",
                            "count": slides.len(),
                            "items": items,
                            "targets": targets,
                            "truncated": slides.len() > MAX_CHANGE_ITEMS,
                        }),
                        Value::Null,
                    );
                }
            }
            "sheet" if changed_set.contains(SHEET_ENTRY) => {
                if let (Some(bt), Some(at)) = (
                    read_file_text(before, SHEET_ENTRY),
                    read_file_text(after, SHEET_ENTRY),
                ) && let Some(ranges) = compare_sheets_summary(&bt, &at)
                    && !ranges.is_empty()
                {
                    let mut items = Vec::new();
                    let mut targets = Vec::new();
                    for (sheet, range) in ranges.iter().take(MAX_CHANGE_ITEMS) {
                        let clean_s = sanitize_line(sheet, 48);
                        let clean_r = sanitize_line(range, 32);
                        let label = if !clean_s.is_empty() && !clean_r.is_empty() {
                            format!("{clean_s}!{clean_r}")
                        } else if !clean_s.is_empty() {
                            clean_s.clone()
                        } else {
                            clean_r
                        };
                        if label.is_empty() {
                            continue;
                        }
                        items.push(json!(label));
                        let mut t = Map::new();
                        t.insert("label".into(), json!(label));
                        if !clean_s.is_empty() {
                            t.insert("sheetName".into(), json!(clean_s));
                        }
                        targets.push(Value::Object(t));
                    }
                    return (
                        json!({
                            "from": from,
                            "to": to,
                            "kind": "ranges",
                            "count": ranges.len(),
                            "items": items,
                            "targets": targets,
                            "truncated": ranges.len() > MAX_CHANGE_ITEMS,
                        }),
                        Value::Null,
                    );
                }
            }
            _ => {}
        }
    }

    let mut items = Vec::new();
    let mut targets = Vec::new();
    for p in paths.iter().take(MAX_CHANGE_ITEMS) {
        let label = sanitize_line(p, 120);
        if label.is_empty() {
            continue;
        }
        items.push(json!(label));
        targets.push(json!({ "label": label }));
    }
    (
        json!({
            "from": from,
            "to": to,
            "kind": "files",
            "count": paths.len(),
            "items": items,
            "targets": targets,
            "truncated": paths.len() > MAX_CHANGE_ITEMS,
        }),
        Value::Null,
    )
}

pub(crate) fn sanitize_thread_wire(thread: &CommentThreadRow) -> Option<Value> {
    if !is_thread_id(&thread.id) {
        return None;
    }
    let anchor_page_number = thread
        .anchor
        .page
        .as_ref()
        .map(|p| p.number)
        .filter(|&n| n >= 1);
    let anchor_page_name = anchor_page_number.and_then(|_| {
        thread
            .anchor
            .page
            .as_ref()
            .and_then(|p| p.name.as_deref())
            .map(|n| sanitize_line(n, 80))
            .filter(|n| !n.is_empty())
    });
    let anchor_page = anchor_page_number.map(|num| match &anchor_page_name {
        Some(name) => format!("{num}. {name}"),
        None => format!("#{num}"),
    });
    let anchor_offset = thread
        .anchor
        .offset
        .filter(|&o| (0..=MAX_OFFSET).contains(&o));
    let anchor_tag = thread
        .anchor
        .tag
        .as_deref()
        .filter(|t| is_element_tag(t))
        .map(ToOwned::to_owned);
    let sent_to = thread
        .sent_to
        .as_deref()
        .filter(|s| !s.is_empty() && utf16_len(s) <= 256 && !has_control_chars(s))
        .map(ToOwned::to_owned);
    let comments: Vec<Value> = thread
        .comments
        .iter()
        .take(MAX_COMMENTS_PER_THREAD)
        .map(|c| {
            let (body, _) = sanitize_multiline(&c.body, COMMENT_CHARS);
            let by_agent = c
                .session_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            let by_owner = c.person == OWNER && !by_agent;
            json!({
                "n": c.n.max(0),
                "byAgent": by_agent,
                "byOwner": by_owner,
                "createdAt": c.created_at.max(0),
                "sentAt": c.sent_at.filter(|&v| v >= 0),
                "body": body.trim(),
            })
        })
        .collect();

    Some(json!({
        "id": thread.id,
        "resolved": thread.resolved_at.is_some(),
        "resolvedAt": thread.resolved_at.filter(|&v| v >= 0),
        "sentAt": thread.sent_at.filter(|&v| v >= 0),
        "sentTo": sent_to,
        "anchorText": sanitize_line(&thread.anchor.text, 240),
        "anchorPath": sanitize_line(&thread.anchor.path, 200),
        "anchorVersion": thread.anchor.version.max(1),
        "anchorOffset": anchor_offset,
        "anchorTag": anchor_tag,
        "anchorPage": anchor_page,
        "anchorPageNumber": anchor_page_number,
        "anchorPageName": anchor_page_name,
        "anchorMissing": thread.anchor.missing,
        "comments": comments,
    }))
}

pub(crate) fn serialize_comment_anchor(anchor: &CommentAnchor) -> Value {
    let mut map = anchor.raw_extra.clone().unwrap_or_default();
    map.insert("version".into(), json!(anchor.version));
    map.insert("path".into(), json!(anchor.path));
    map.insert(
        "page".into(),
        match &anchor.page {
            Some(p) => json!({ "number": p.number, "name": p.name }),
            None => Value::Null,
        },
    );
    map.insert("offset".into(), json!(anchor.offset));
    map.insert("tag".into(), json!(anchor.tag));
    map.insert("text".into(), json!(anchor.text));
    map.insert("missing".into(), json!(anchor.missing));
    Value::Object(map)
}

pub(crate) fn parse_stored_anchor(raw_json: &str) -> CommentAnchor {
    let parsed = serde_json::from_str::<Value>(raw_json).ok();
    let obj = parsed.as_ref().and_then(Value::as_object);
    let version = obj
        .and_then(|o| o.get("version"))
        .and_then(safe_i64)
        .filter(|&v| v >= 1)
        .unwrap_or(1);
    let path = obj
        .and_then(|o| o.get("path"))
        .and_then(Value::as_str)
        .unwrap_or(ARTIFACT_ENTRY)
        .to_owned();
    let page = obj
        .and_then(|o| o.get("page"))
        .and_then(Value::as_object)
        .and_then(|p| {
            let number = p.get("number").and_then(safe_i64).filter(|&n| n >= 1)?;
            let name = p.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
            Some(CommentPageRef { number, name })
        });
    let offset = obj.and_then(|o| o.get("offset")).and_then(safe_i64);
    let tag = obj
        .and_then(|o| o.get("tag"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let text = obj
        .and_then(|o| o.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let missing = obj.and_then(|o| o.get("missing")).and_then(Value::as_bool) == Some(true);
    let has_nodes = obj
        .and_then(|o| o.get("nodes"))
        .is_some_and(|v| !v.is_null());
    let raw_extra = obj.map(|o| {
        let mut extra = Map::new();
        for (k, v) in o {
            if !matches!(
                k.as_str(),
                "version" | "path" | "page" | "offset" | "tag" | "text" | "missing"
            ) {
                extra.insert(k.clone(), v.clone());
            }
        }
        extra
    });
    CommentAnchor {
        version,
        path,
        page,
        offset,
        tag,
        text,
        missing,
        has_nodes,
        raw_extra,
    }
}
